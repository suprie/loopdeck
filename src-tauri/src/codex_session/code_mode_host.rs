//! Discover and supervise the Code Mode host process bundled with Codex.

use crate::error::AppError;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child as StdChild, Command as StdCommand, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The official Code Mode sidecar publishes its ephemeral localhost gRPC
/// endpoint on stdout before accepting the app-server connection.
const CODE_MODE_HOST_START_TIMEOUT: Duration = Duration::from_secs(5);
/// Launch Codex's bundled V8 host explicitly instead of relying on the
/// app-server's implicit sibling-binary lookup. The host executes Code Mode
/// cells and delegates nested `tools.*` calls to Codex's normal executor.
pub(super) fn spawn_code_mode_host_binary(binary: &Path) -> Result<(StdChild, String), AppError> {
    let mut child = StdCommand::new(binary)
        .arg("--listen")
        .arg("grpc://127.0.0.1:0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            AppError::Agent(format!("failed to start Codex Code Mode host: {error}"))
        })?;
    let Some(stdout) = child.stdout.take() else {
        terminate_code_mode_host(&mut child);
        return Err(AppError::Agent(
            "Codex Code Mode host stdout unavailable".into(),
        ));
    };
    let Some(stderr) = child.stderr.take() else {
        terminate_code_mode_host(&mut child);
        return Err(AppError::Agent(
            "Codex Code Mode host stderr unavailable".into(),
        ));
    };
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            tracing::debug!(target: "loopdeck::codex_code_mode", "{line}");
        }
    });
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = std::io::BufReader::new(stdout)
            .read_line(&mut line)
            .map(|_| line.trim().to_owned());
        let _ = sender.send(result);
    });
    let endpoint = match receiver.recv_timeout(CODE_MODE_HOST_START_TIMEOUT) {
        Ok(Ok(endpoint)) => endpoint,
        Ok(Err(error)) => {
            terminate_code_mode_host(&mut child);
            return Err(AppError::Agent(format!(
                "failed to read Codex Code Mode endpoint: {error}"
            )));
        }
        Err(_) => {
            terminate_code_mode_host(&mut child);
            return Err(AppError::Agent(
                "Codex Code Mode host did not publish an endpoint within 5s".into(),
            ));
        }
    };
    if !is_safe_code_mode_endpoint(&endpoint) {
        terminate_code_mode_host(&mut child);
        return Err(AppError::Agent(format!(
            "Codex Code Mode host published an unsafe endpoint: {endpoint}"
        )));
    }
    Ok((child, endpoint))
}

pub(super) fn is_safe_code_mode_endpoint(endpoint: &str) -> bool {
    endpoint.starts_with("grpc://127.0.0.1:") || endpoint.starts_with("http://127.0.0.1:")
}

pub(super) fn terminate_code_mode_host(child: &mut StdChild) {
    let _ = child.kill();
    let _ = child.wait();
}

pub(super) fn code_mode_host_binary(codex_binary: &Path) -> Result<PathBuf, AppError> {
    // `binary::codex()` deliberately returns the vetted PATH entry, which can
    // be a symlink such as `/usr/local/bin/codex`. Follow it before searching
    // npm's package layout for the bundled sidecar.
    let codex_binary = std::fs::canonicalize(codex_binary).map_err(|error| {
        AppError::Agent(format!(
            "cannot resolve Codex binary {}: {error}",
            codex_binary.display()
        ))
    })?;
    let host_name = if cfg!(windows) {
        "codex-code-mode-host.exe"
    } else {
        "codex-code-mode-host"
    };
    let sibling = codex_binary.parent().map(|dir| dir.join(host_name));
    if let Some(path) = sibling.filter(|path| path.is_file()) {
        return Ok(path);
    }
    // npm's public `codex` executable is a Node launcher. Its native binary
    // and the sidecar live in its optional platform package beneath this root.
    let Some(package_root) = codex_binary.parent().and_then(Path::parent) else {
        return Err(AppError::Agent("cannot locate Codex package root".into()));
    };
    let packages = package_root.join("node_modules").join("@openai");
    let entries = std::fs::read_dir(&packages).map_err(|error| {
        AppError::Agent(format!(
            "cannot locate Codex Code Mode host near {}: {error}",
            codex_binary.display()
        ))
    })?;
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("codex-") {
            continue;
        }
        let vendor = entry.path().join("vendor");
        let Ok(targets) = std::fs::read_dir(vendor) else {
            continue;
        };
        for target in targets.flatten() {
            let candidate = target.path().join("bin").join(host_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(AppError::Agent(format!(
        "Codex Code Mode host is not installed beside {}",
        codex_binary.display()
    )))
}
