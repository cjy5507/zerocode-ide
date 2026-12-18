//! Installing an app on an iOS Simulator.

use std::process::Command;

use crate::emulator::capability::{APP_COMMAND_TIMEOUT, COMMAND_OUTPUT_BYTES, app_path};
use crate::emulator::process::run_bounded;

pub(super) fn install_app(udid: &str, path: &str) -> Result<(), String> {
    let path = app_path(path, "app", true)?;
    let mut command = simctl();
    command.args(["install", udid]).arg(path);
    run_bounded(command, APP_COMMAND_TIMEOUT, COMMAND_OUTPUT_BYTES)?
        .ensure_success("iOS 앱 설치에 실패했습니다")?;
    Ok(())
}

fn simctl() -> Command {
    // The one cached resolution every simctl door shares — see
    // `ios::simctl_command`.
    super::simctl_command()
}
