//! Encrypted backup of the AGY sign-ins, run by the owner in a terminal.
//! gpg asks for the passphrase itself; agya never sees it and never reads a token.

use crate::core::{self, Res};
use std::env;
use std::fs;
use std::io::IsTerminal;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn text<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

fn at_terminal() -> Res<()> {
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        Ok(())
    } else {
        Err("export and import must be run by you in a terminal".into())
    }
}

fn gpg() -> Command {
    let mut command = Command::new(env::var_os("AGYA_GPG").unwrap_or_else(|| "gpg".into()));
    // Do not keep the passphrase around after this run.
    command.arg("--no-symkey-cache");
    if env::var_os("GPG_TTY").is_none() {
        if let Ok(tty) = fs::read_link("/proc/self/fd/0") {
            command.env("GPG_TTY", tty);
        }
    }
    command
}

/// Write every account's AGY sign-in, settings and conversations to one encrypted file.
pub fn export(file: &Path) -> Res<usize> {
    at_terminal()?;
    if file.exists() {
        return Err(format!("{} already exists; choose another name", file.display()));
    }
    let root = core::data_dir();
    let names = core::with_state(|s| s.accounts.keys().cloned().collect::<Vec<_>>())?;
    let mut members = vec!["state.json".to_string()];
    for name in &names {
        if core::in_use(name) {
            return Err(format!("{name} is in use; close its session first"));
        }
        let member = format!("accounts/{name}/home/.gemini");
        if root.join(&member).is_dir() {
            members.push(member);
        }
    }
    let count = members.len() - 1;
    if root.join("shared").is_dir() {
        members.push("shared".to_string());
    }
    if count == 0 {
        return Err("no account has anything to export yet".into());
    }
    let file = std::path::absolute(file).map_err(text)?;
    let mut tar = Command::new("tar")
        .arg("-C")
        .arg(&root)
        .args(["-cz", "--exclude=log", "--exclude=crashes", "--exclude=updater", "--exclude=*.log"])
        .args(&members)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(text)?;
    let packed = tar.stdout.take().ok_or("tar gave no output")?;
    let sealed = gpg().args(["--symmetric", "--cipher-algo", "AES256", "-o"]).arg(&file).stdin(packed).status();
    let tarred = tar.wait().map_err(text)?;
    if !(tarred.success() && sealed.is_ok_and(|s| s.success())) {
        let _ = fs::remove_file(&file);
        return Err("export failed; no file was kept".into());
    }
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).map_err(text)?;
    Ok(count)
}

/// Add the accounts from an export. Accounts that already exist are left alone.
pub fn import(file: &Path) -> Res<(Vec<String>, Vec<String>)> {
    at_terminal()?;
    if !file.is_file() {
        return Err(format!("no such file: {}", file.display()));
    }
    core::with_state(|_| ())?; // creates the private data folder
    let stage = core::data_dir().join(format!("import-{}", std::process::id()));
    fs::create_dir(&stage).map_err(text)?;
    let result = fs::set_permissions(&stage, fs::Permissions::from_mode(0o700))
        .map_err(text)
        .and_then(|_| unpack(file, &stage))
        .and_then(|_| merge(&stage));
    let _ = fs::remove_dir_all(&stage);
    result
}

fn unpack(file: &Path, stage: &Path) -> Res<()> {
    let mut open = gpg().arg("--decrypt").arg(file).stdout(Stdio::piped()).spawn().map_err(text)?;
    let plain = open.stdout.take().ok_or("gpg gave no output")?;
    let unpacked = Command::new("tar").arg("-C").arg(stage).args(["-xz", "--no-same-owner"]).stdin(plain).status();
    let opened = open.wait().map_err(text)?;
    if opened.success() && unpacked.is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        Err("could not open the export (wrong passphrase or damaged file)".into())
    }
}

/// A folder that is really there, not a link pointing somewhere else.
fn real_dir(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}

fn merge(stage: &Path) -> Res<(Vec<String>, Vec<String>)> {
    let saved = fs::read_to_string(stage.join("state.json")).map_err(|_| "this is not an agya export")?;
    let saved: core::State = serde_json::from_str(&saved).map_err(text)?;
    let (mut added, mut kept) = (Vec::new(), Vec::new());
    for (name, info) in &saved.accounts {
        if !core::valid_name(name) {
            continue;
        }
        let account = stage.join("accounts").join(name);
        let source: PathBuf = account.join("home/.gemini");
        if ![stage.join("accounts"), account.clone(), account.join("home"), source.clone()].iter().all(|p| real_dir(p)) {
            continue;
        }
        let target = core::account_dir(name)?.join("home/.gemini");
        if target.exists() {
            kept.push(name.clone());
            continue;
        }
        core::add_empty(name)?;
        fs::rename(&source, &target).map_err(text)?;
        if let Some(label) = &info.label {
            core::set_label(name, label)?;
        }
        added.push(name.clone());
    }
    // Conversations: bring them in, then point every restored account at them.
    let from = stage.join("shared/antigravity-cli");
    if real_dir(&stage.join("shared")) && real_dir(&from) {
        for entry in fs::read_dir(&from).map_err(text)?.flatten() {
            let to = core::data_dir().join("shared/antigravity-cli").join(entry.file_name());
            if real_dir(&entry.path()) {
                core::merge_dir(&entry.path(), &to)?;
            } else if to.symlink_metadata().is_err() {
                fs::create_dir_all(to.parent().unwrap_or(Path::new("."))).map_err(text)?;
                fs::rename(entry.path(), &to).map_err(text)?;
            }
        }
    }
    for name in &added {
        core::share_conversations(name, true)?;
    }
    core::with_state(|s| {
        if s.preferred.is_none() {
            s.preferred = saved.preferred.clone().filter(|n| s.accounts.contains_key(n));
        }
    })?;
    Ok((added, kept))
}
