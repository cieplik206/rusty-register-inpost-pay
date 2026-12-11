use std::process::ExitCode;

/// An unoptimized build's request futures outgrow the default 2 MiB worker stack.
const WORKER_STACK_BYTES: &str = "8388608";

fn main() -> ExitCode {
    if std::env::var_os("RUST_MIN_STACK").is_none() {
        // SAFETY: nothing else runs yet; the runtime and its threads start in `run()`.
        unsafe { std::env::set_var("RUST_MIN_STACK", WORKER_STACK_BYTES) };
    }

    app::configure().run()
}
