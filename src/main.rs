mod cdp_ws;
mod daemon;
mod mcp;
mod os_actions;

use std::io::{self, BufReader};

fn should_skip_daemon() -> bool {
    std::env::var("AGY_CTX_SKIP_DAEMON")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn main() {
    // Cache host directory hints and scrub sensitive inherited env vars while single-threaded,
    // ensuring even in-process Win32 ShellExecuteW launches inherit a clean environment.
    daemon::init_host_env_cache();
    os_actions::scrub_current_process_env();

    let daemon = if should_skip_daemon() {
        None
    } else {
        daemon::DaemonHandle::start().ok()
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    mcp::serve_stdio(&mut reader, &mut writer);

    if let Some(handle) = daemon {
        handle.stop(true);
    }
}
