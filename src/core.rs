//! Accounts, quota, and running agy. Each account has its own AGY home and Chrome
//! profile. Signing in is always done by the owner: nothing here reads, copies or
//! enters a code, password or token, or clicks anything on a sign-in page.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const OK: &str = "ready";
pub const EXHAUSTED: &str = "quota used up";
pub const SIGN_IN: &str = "sign-in needed";
pub const ERROR: &str = "check failed";
pub const NEW: &str = "not checked";
const EMPTY: f64 = 0.001;
const NO_BUS: &str = "unix:path=/nonexistent";

pub type Res<T> = Result<T, String>;

fn text<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Info {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub left: Option<f64>,
    #[serde(default)]
    pub resets: Option<String>,
    #[serde(default)]
    pub checked: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    pub accounts: BTreeMap<String, Info>,
    #[serde(default)]
    pub preferred: Option<String>,
}

fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_default())
}

pub fn data_dir() -> PathBuf {
    match env::var_os("AGY_ACCOUNTS_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home().join(".local/share/agy-accounts"),
    }
}

fn find(program: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|path| path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

fn agy_bin() -> Res<PathBuf> {
    env::var_os("AGY_BIN")
        .map(PathBuf::from)
        .or_else(|| find("agy"))
        .ok_or_else(|| "agy was not found on PATH".into())
}

fn private_dir(path: &Path) -> Res<()> {
    fs::create_dir_all(path).map_err(text)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(text)
}

pub fn valid_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 32
        && name.starts_with(plain)
        && name.chars().all(|c| plain(c) || c == '-' || c == '_')
}

pub fn account_dir(name: &str) -> Res<PathBuf> {
    if !valid_name(name) {
        return Err("account names use a-z, 0-9, - and _ (max 32)".into());
    }
    Ok(data_dir().join("accounts").join(name))
}

/// Load the state under a lock, change it, then save it and the readable ledger.
pub fn with_state<T>(change: impl FnOnce(&mut State) -> T) -> Res<T> {
    let root = data_dir();
    private_dir(&root)?;
    let lock = File::create(root.join(".lock")).map_err(text)?;
    lock.lock().map_err(text)?;
    let path = root.join("state.json");
    let mut state: State = match fs::read_to_string(&path) {
        Ok(saved) => serde_json::from_str(&saved).map_err(|e| format!("state.json is damaged: {e}"))?,
        Err(_) => State::default(),
    };
    let out = change(&mut state);
    let tmp = root.join("state.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&state).map_err(text)? + "\n").map_err(text)?;
    fs::rename(&tmp, &path).map_err(text)?;
    fs::write(root.join("accounts.md"), ledger(&state)).map_err(text)?;
    Ok(out)
}

pub fn percent(left: Option<f64>) -> String {
    left.map_or("-".into(), |v| format!("{:.0}%", v * 100.0))
}

pub fn ledger(state: &State) -> String {
    let mut out = String::from("# AGY accounts\n\n| Account | Status | Left | Resets (UTC) | Checked (UTC) | Note |\n|---|---|---|---|---|---|\n");
    for (name, i) in &state.accounts {
        out += &format!(
            "| {name} | {} | {} | {} | {} | {} |\n",
            i.status,
            percent(i.left),
            i.resets.as_deref().unwrap_or("-"),
            i.checked.as_deref().unwrap_or("-"),
            i.label.as_deref().unwrap_or("-"),
        );
    }
    out
}

/// Environment that keeps one account's AGY files apart from all others.
pub fn account_env(command: &mut Command, name: &str) -> Res<()> {
    let base = account_dir(name)?;
    for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
        command.env_remove(key);
    }
    let gitconfig = home().join(".gitconfig");
    if gitconfig.exists() && env::var_os("GIT_CONFIG_GLOBAL").is_none() {
        command.env("GIT_CONFIG_GLOBAL", gitconfig);
    }
    command.env("HOME", base.join("home"));
    // Without a session bus AGY cannot reach the shared system keyring.
    command.env("DBUS_SESSION_BUS_ADDRESS", NO_BUS);
    Ok(())
}

/// UTC "YYYY-MM-DD HH:MM" for a Unix time.
pub fn utc(seconds: u64) -> String {
    let (days, rest) = ((seconds / 86400) as i64, seconds % 86400);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", rest / 3600, rest % 3600 / 60)
}

/// (fraction left, reset time) for the quota group used by `model`.
pub fn parse_usage(output: &str, model: &str) -> Option<(f64, String)> {
    let answer: Value = serde_json::from_str(output).ok()?;
    let groups = answer["command"]["data"]["groups"].as_array()?;
    let gemini = model.to_lowercase().starts_with("gemini");
    let mut chosen: Vec<&Value> = groups
        .iter()
        .filter(|g| g["name"].as_str().unwrap_or("").to_lowercase().contains("gemini") == gemini)
        .collect();
    if chosen.is_empty() {
        chosen = groups.iter().collect();
    }
    let buckets: Vec<(f64, String)> = chosen
        .iter()
        .filter_map(|g| g["buckets"].as_array())
        .flatten()
        .filter_map(|b| Some((b["remaining_fraction"].as_f64()?, b["reset_time"].as_str().unwrap_or("").to_string())))
        .collect();
    let left = buckets.iter().map(|b| b.0).fold(f64::INFINITY, f64::min);
    if buckets.is_empty() {
        return None;
    }
    let empty = buckets.iter().filter(|b| b.0 <= EMPTY).map(|b| b.1.clone()).max();
    let resets = empty.or_else(|| buckets.iter().map(|b| b.1.clone()).min())?;
    Some((left, resets))
}

/// Run a command, killing it after `limit`. Returns (stdout, stderr).
fn output_within(mut command: Command, limit: Duration) -> Option<(String, String)> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    fn drain(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<String> {
        thread::spawn(move || {
            let mut out = String::new();
            let _ = pipe.read_to_string(&mut out);
            out
        })
    }
    let stdout = drain(child.stdout.take()?);
    let stderr = drain(child.stderr.take()?);
    let start = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(50));
    }
    Some((stdout.join().ok()?, stderr.join().ok()?))
}

fn notify(message: &str) {
    if find("notify-send").is_some() {
        let _ = Command::new("notify-send").args(["AGY accounts", message]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

pub fn require(name: &str) -> Res<()> {
    account_dir(name)?;
    if with_state(|s| s.accounts.contains_key(name))? {
        Ok(())
    } else {
        Err(format!("unknown account: {name} (add it first)"))
    }
}

pub fn check(name: &str, model: &str) -> Res<Info> {
    require(name)?;
    let mut command = Command::new(agy_bin()?);
    command.args(["usage", "--json"]).current_dir(account_dir(name)?);
    account_env(&mut command, name)?;
    let mut info = Info { status: ERROR.into(), ..Info::default() };
    if let Some((stdout, stderr)) = output_within(command, Duration::from_secs(60)) {
        if (stdout.clone() + &stderr).to_lowercase().contains("please sign in") {
            info.status = SIGN_IN.into();
        } else if let Some((left, resets)) = parse_usage(&stdout, model) {
            info.status = if left > EMPTY { OK } else { EXHAUSTED }.into();
            info.left = Some(left);
            info.resets = Some(resets);
        }
    }
    info.checked = Some(utc(SystemTime::now().duration_since(UNIX_EPOCH).map_err(text)?.as_secs()));
    let (info, newly) = with_state(|s| {
        let old = s.accounts.entry(name.into()).or_default();
        info.label = old.label.take();
        let newly = info.status == SIGN_IN && old.status != SIGN_IN;
        *old = info.clone();
        (info, newly)
    })?;
    if newly {
        notify(&format!("AGY account '{name}' needs you to sign in"));
    }
    Ok(info)
}

pub fn next_name() -> Res<String> {
    with_state(|s| (1..).map(|n| format!("acc{n:02}")).find(|n| !s.accounts.contains_key(n)).unwrap_or_default())
}

pub fn add(name: &str) -> Res<()> {
    let base = account_dir(name)?;
    for path in [data_dir(), data_dir().join("accounts"), base.clone(), base.join("home"), base.join("chrome")] {
        private_dir(&path)?;
    }
    with_state(|s| {
        s.accounts.entry(name.into()).or_insert_with(|| Info { status: NEW.into(), ..Info::default() });
    })
}

pub fn set_preferred(name: &str) -> Res<()> {
    require(name)?;
    with_state(|s| s.preferred = Some(name.into()))
}

pub fn set_label(name: &str, label: &str) -> Res<()> {
    require(name)?;
    let label: String = label.trim().chars().filter(|c| !c.is_control() && *c != '|').take(60).collect();
    with_state(|s| {
        if let Some(info) = s.accounts.get_mut(name) {
            info.label = (!label.is_empty()).then_some(label);
        }
    })
}

fn chrome_command(name: &str) -> Res<Vec<String>> {
    let chrome = ["google-chrome-stable", "google-chrome", "chromium"]
        .iter()
        .find_map(|c| find(c))
        .ok_or("Chrome or Chromium was not found")?;
    // No remote-debugging flag: nothing can drive this browser.
    Ok(vec![
        chrome.to_string_lossy().into_owned(),
        format!("--user-data-dir={}", account_dir(name)?.join("chrome").display()),
        "--no-first-run".into(),
    ])
}

pub fn open_browser(name: &str) -> Res<()> {
    require(name)?;
    let command = chrome_command(name)?;
    detached(Command::new(&command[0]).args(&command[1..]).arg("https://accounts.google.com/"))
}

fn detached(command: &mut Command) -> Res<()> {
    use std::os::unix::process::CommandExt;
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(text)?;
    thread::spawn(move || child.wait());
    Ok(())
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Interactive AGY for an account. Links it opens go to that account's Chrome profile.
fn interactive(name: &str, dir: &Path) -> Res<Command> {
    let base = account_dir(name)?;
    let mut command = Command::new(agy_bin()?);
    command.current_dir(dir);
    account_env(&mut command, name)?;
    if let Ok(chrome) = chrome_command(name) {
        let mut words = vec!["env".to_string(), format!("HOME={}", home().display())];
        if let Ok(bus) = env::var("DBUS_SESSION_BUS_ADDRESS") {
            words.push(format!("DBUS_SESSION_BUS_ADDRESS={bus}"));
        }
        words.extend(chrome);
        let shim_dir = base.join("bin");
        private_dir(&shim_dir)?;
        let shim = shim_dir.join("xdg-open");
        let line = words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
        fs::write(&shim, format!("#!/bin/sh\nexec {line} \"$@\"\n")).map_err(text)?;
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).map_err(text)?;
        let mut path = vec![shim_dir];
        path.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        command.env("PATH", env::join_paths(path).map_err(text)?).env("BROWSER", shim);
    }
    Ok(command)
}

fn busy_file(name: &str) -> Res<File> {
    File::options().create(true).append(true).open(account_dir(name)?.join("busy")).map_err(text)
}

/// True while a session or task is using the account.
pub fn in_use(name: &str) -> bool {
    busy_file(name).is_ok_and(|f| f.try_lock().is_err())
}

/// The owner signs in at the keyboard.
pub fn login(name: &str) -> Res<Info> {
    require(name)?;
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err("login must be run by you in a terminal".into());
    }
    println!("Sign in to the Google account for '{name}', then type /exit.");
    interactive(name, &account_dir(name)?.join("home"))?.status().map_err(text)?;
    check(name, "gemini")
}

/// Interactive AGY session in `dir`. Several may run at once.
pub fn session(name: &str, dir: &Path, args: &[String]) -> Res<i32> {
    require(name)?;
    safe(args)?;
    if !dir.is_dir() {
        return Err(format!("not a folder: {}", dir.display()));
    }
    let mark = busy_file(name)?;
    // Shared: more sessions may join, but `run` leaves this account alone.
    let _ = mark.try_lock_shared();
    let status = interactive(name, dir)?.args(args).status().map_err(text)?;
    Ok(status.code().unwrap_or(1))
}

/// Open a session in a new terminal window or tmux window.
pub fn session_window(name: &str, dir: &Path, args: &[String]) -> Res<()> {
    require(name)?;
    safe(args)?;
    if !dir.is_dir() {
        return Err(format!("not a folder: {}", dir.display()));
    }
    let terminal: Vec<String> = if let Ok(chosen) = env::var("AGYA_TERMINAL") {
        chosen.split_whitespace().map(String::from).collect()
    } else if env::var_os("TMUX").is_some() {
        vec!["tmux".into(), "new-window".into(), "-n".into(), name.into()]
    } else {
        [("konsole", "-e"), ("kitty", "--"), ("alacritty", "-e"), ("foot", "--"), ("xterm", "-e")]
            .iter()
            .find(|(program, _)| find(program).is_some())
            .map(|(program, flag)| vec![program.to_string(), flag.to_string()])
            .ok_or("no terminal program found; use h to run it here")?
    };
    let (program, rest) = terminal.split_first().ok_or("AGYA_TERMINAL is empty")?;
    let me = env::current_exe().map_err(text)?;
    detached(Command::new(program).args(rest).arg(me).args(["session", name, "--dir"]).arg(dir).arg("--").args(args))
}

fn safe(args: &[String]) -> Res<()> {
    if args.iter().any(|a| a.contains("dangerously-skip-permissions")) {
        return Err("--dangerously-skip-permissions is not allowed".into());
    }
    Ok(())
}

/// First idle account with quota: the preferred one, then by name. Holds it while used.
fn pick(model: &str, only: Option<&str>, tried: &[String]) -> Res<Option<(String, File)>> {
    let mut names = with_state(|s| {
        let mut names: Vec<String> = s.accounts.keys().cloned().collect();
        names.sort_by_key(|n| s.preferred.as_ref() != Some(n));
        names
    })?;
    names.retain(|n| !tried.contains(n) && only.is_none_or(|o| o == n));
    for name in names {
        let mark = busy_file(&name)?;
        if mark.try_lock().is_ok() && check(&name, model)?.status == OK {
            return Ok(Some((name, mark)));
        }
    }
    Ok(None)
}

fn option<'a>(args: &'a [String], flag: &str, default: &'a str) -> &'a str {
    for (index, item) in args.iter().enumerate() {
        if item == flag {
            if let Some(value) = args.get(index + 1) {
                return value;
            }
        }
        if let Some(value) = item.strip_prefix(flag).and_then(|v| v.strip_prefix('=')) {
            return value;
        }
    }
    default
}

/// AGY can report SUCCESS although it was blocked or answered nothing.
fn problem(stdout: &str) -> Option<&'static str> {
    let answer: Value = serde_json::from_str(stdout).ok()?;
    if answer["denied_actions"].as_array().is_some_and(|a| !a.is_empty()) {
        Some("AGY was denied an action")
    } else if answer["response"].as_str().is_some_and(|r| r.trim().is_empty()) {
        Some("AGY gave an empty answer")
    } else {
        None
    }
}

/// Headless AGY task on an account that has quota. Returns the exit code.
pub fn run(args: &[String], only: Option<&str>) -> Res<i32> {
    if args.is_empty() {
        return Err("give the agy arguments after --, for example: run -- -p \"TASK\" --mode plan".into());
    }
    safe(args)?;
    if let Some(name) = only {
        require(name)?;
    }
    let model = option(args, "--model", "gemini");
    let read_only = option(args, "--mode", "") == "plan";
    let mut tried = Vec::new();
    loop {
        let Some((name, _held)) = pick(model, only, &tried)? else {
            match only {
                Some(name) => eprintln!("agya: {name} is busy, signed out or out of quota. See: agya status"),
                None => eprintln!("agya: no idle, signed-in account has quota left. See: agya status"),
            }
            return Ok(3);
        };
        tried.push(name.clone());
        eprintln!("agya: using {name}");
        let mut command = Command::new(agy_bin()?);
        command.args(args).stdin(Stdio::null());
        account_env(&mut command, &name)?;
        let done = command.output().map_err(text)?;
        let stdout = String::from_utf8_lossy(&done.stdout);
        let succeeded = done.status.success()
            && serde_json::from_str::<Value>(&stdout).map_or(true, |v| v["status"] != "ERROR");
        let after = if succeeded { String::new() } else { check(&name, model)?.status };
        let stopped = after == EXHAUSTED || after == SIGN_IN;
        if stopped && read_only && only.is_none() {
            eprintln!("agya: {name} stopped ({after}); trying the next account");
            continue;
        }
        std::io::stdout().write_all(&done.stdout).map_err(text)?;
        std::io::stderr().write_all(&done.stderr).map_err(text)?;
        if stopped {
            eprintln!("agya: not repeated automatically, because the task may have changed files. Check them, then run again.");
        }
        if succeeded {
            if let Some(reason) = problem(&stdout) {
                eprintln!("agya: {reason}; do not treat this as done");
                return Ok(4);
            }
            return Ok(0);
        }
        return Ok(done.status.code().filter(|c| *c != 0).unwrap_or(1));
    }
}
