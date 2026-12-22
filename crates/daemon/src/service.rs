//! Generates user-level 24/7 service files (`systemd --user` on Linux, `launchd` on macOS).

use std::path::Path;

#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn render_systemd_unit(
    bin_path: &Path,
    config_path: &Path,
    workspace: Option<&Path>,
) -> String {
    let mut exec = format!(
        "\"{}\" serve --config \"{}\"",
        bin_path.display(),
        config_path.display()
    );
    if let Some(ws) = workspace {
        exec.push_str(&format!(" --workspace \"{}\"", ws.display()));
    }
    format!(
        "[Unit]\n\
Description=Tokion Code 24/7 AI Coding Agent Daemon\n\
After=network-online.target\n\
Wants=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
ExecStart={exec}\n\
Restart=always\n\
RestartSec=5\n\
Environment=RUST_LOG=info\n\
NoNewPrivileges=false\n\
\n\
[Install]\n\
WantedBy=default.target\n"
    )
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn render_launchd_plist(
    bin_path: &Path,
    config_path: &Path,
    workspace: Option<&Path>,
) -> String {
    let mut args = format!(
        "    <string>{}</string>\n    <string>serve</string>\n    <string>--config</string>\n    <string>{}</string>\n",
        xml_escape(&bin_path.display().to_string()),
        xml_escape(&config_path.display().to_string()),
    );
    if let Some(ws) = workspace {
        args.push_str(&format!(
            "    <string>--workspace</string>\n    <string>{}</string>\n",
            xml_escape(&ws.display().to_string())
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n\
  <key>Label</key><string>io.tokion.code</string>\n\
  <key>ProgramArguments</key><array>\n{args}  </array>\n\
  <key>RunAtLoad</key><true/>\n\
  <key>KeepAlive</key><true/>\n\
</dict></plist>\n"
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
