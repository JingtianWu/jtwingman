//! A stand-in for the browser service: a `bin/node` script that records each start (its home,
//! token and control port), prints a log line and the ready line with the port in its folder's
//! `port` file, and runs until its stdin closes.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub(crate) fn fake_service(dir: &Path, port: u16) {
    write_service(
        dir,
        r#"#!/bin/sh
dir=$(cd "$(dirname "$0")/.." && pwd)
echo "$JT_BROWSER_HOME $JT_BROWSER_TOKEN" >> "$dir/starts"
echo "$JT_BROWSER_CONTROL_PORT" >> "$dir/control_ports"
echo "starting"
printf '{"ready":true,"port":%s}\n' "$(cat "$dir/port")"
cat > /dev/null
"#,
    );
    std::fs::write(dir.join("port"), port.to_string()).expect("write port");
}

/// A service that exits before its ready line.
pub(crate) fn failing_service(dir: &Path) {
    write_service(dir, "#!/bin/sh\necho 'cannot start' >&2\nexit 3\n");
}

fn write_service(dir: &Path, script: &str) {
    std::fs::create_dir_all(dir.join("bin")).expect("create bin");
    std::fs::create_dir_all(dir.join("dist")).expect("create dist");
    std::fs::write(dir.join("dist/main.js"), "").expect("write entry");
    let node = dir.join("bin/node");
    std::fs::write(&node, script).expect("write script");
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// Each start the service recorded: its home and token.
pub(crate) fn starts(dir: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(dir.join("starts"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let (home, token) = line.split_once(' ').expect("home and token");
            (home.to_string(), token.to_string())
        })
        .collect()
}

/// The control port each start was given.
pub(crate) fn control_ports(dir: &Path) -> Vec<u16> {
    std::fs::read_to_string(dir.join("control_ports"))
        .unwrap_or_default()
        .lines()
        .map(|line| line.trim().parse().expect("a control port"))
        .collect()
}
