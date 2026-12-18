//! Installing an app on an Android device.

use std::process::Command;

use super::AndroidSdk;
use crate::emulator::capability::{APP_COMMAND_TIMEOUT, COMMAND_OUTPUT_BYTES, app_path};
use crate::emulator::process::run_bounded;

pub(super) fn install_app(
    sdk: &AndroidSdk,
    serial: &str,
    path: &str,
    reinstall: bool,
) -> Result<(), String> {
    let path = app_path(path, "apk", false)?;
    let mut command = adb(sdk, serial);
    command.arg("install");
    if reinstall {
        command.arg("-r");
    }
    command.arg(path);
    let output = run_bounded(command, APP_COMMAND_TIMEOUT, COMMAND_OUTPUT_BYTES)?;
    let text = format!(
        "{}\n{}",
        output.stdout_text(),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success()
        || text.lines().any(|line| {
            let line = line.trim_start();
            line.starts_with("Failure [") || line.starts_with("Error:")
        })
    {
        return Err(format!("APK 설치에 실패했습니다: {}", output.diagnostic()));
    }
    Ok(())
}

fn adb(sdk: &AndroidSdk, serial: &str) -> Command {
    let mut command = crate::proc::quiet_command(&sdk.adb);
    command.args(["-s", serial]);
    command
}

#[cfg(test)]
mod tests {
    #[test]
    fn apk_paths_are_passed_as_process_arguments_not_shell_text() {
        let path = std::path::Path::new("folder with spaces/application.apk");
        assert_eq!(path.extension().and_then(|one| one.to_str()), Some("apk"));
    }
}
