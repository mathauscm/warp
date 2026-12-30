//! Opening local files in the user's web browser, rather than in the app of their type.

use std::path::{Path, PathBuf};

use command::r#async::Command;
use warpui::{View, ViewContext};

use crate::native_chat::artifacts::helpers::file_url;

/// Prints the path of the default browser's app.
#[cfg(target_os = "macos")]
const DEFAULT_BROWSER_SCRIPT: &str = "ObjC.import('AppKit'); \
    $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL(\
    $.NSURL.URLWithString('https://example.com')).path.js";

/// Opens `path` in the default browser, or in the app of its type when there's no telling which
/// browser that is.
pub fn open_in_browser<V: View>(path: PathBuf, ctx: &mut ViewContext<V>) {
    ctx.spawn(
        async move { (open_file(&path).await, path) },
        |_, (is_open, path), ctx| {
            if !is_open {
                ctx.open_url(&file_url(&path));
            }
        },
    );
}

async fn open_file(path: &Path) -> bool {
    let Some(mut command) = open_command(path).await else {
        return false;
    };
    match command.status().await {
        Ok(status) => status.success(),
        Err(err) => {
            log::warn!("Can't open a file in the browser: {err}");
            false
        }
    }
}

#[cfg(target_os = "macos")]
async fn open_command(path: &Path) -> Option<Command> {
    let mut script = Command::new("/usr/bin/osascript");
    script.args(["-l", "JavaScript", "-e", DEFAULT_BROWSER_SCRIPT]);
    let browser = output_line(script).await?;
    let mut command = Command::new("/usr/bin/open");
    command.args(["-a", &browser, &file_url(path)]);
    Some(command)
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
async fn open_command(path: &Path) -> Option<Command> {
    let mut settings = Command::new("xdg-settings");
    settings.args(["get", "default-web-browser"]);
    let browser = output_line(settings).await?;
    let mut command = Command::new("gtk-launch");
    command.args([&browser, &file_url(path)]);
    Some(command)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
async fn open_command(_path: &Path) -> Option<Command> {
    None
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
async fn output_line(mut command: Command) -> Option<String> {
    let output = command.output().await.ok()?;
    let line = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (output.status.success() && !line.is_empty()).then_some(line)
}
