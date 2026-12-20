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
