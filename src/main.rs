mod core;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "agya: several Google accounts for Antigravity (agy)

  agya                      open the terminal screen
  agya add [NAME]           add an account
  agya browser NAME         open the account's Chrome profile
  agya login NAME           sign in to AGY yourself
  agya session NAME [--dir FOLDER] [--window]
                            interactive AGY on that account
  agya use NAME             make tasks use this account first
  agya note NAME TEXT       remember which account this is
  agya status [--cached]    quota for every account
  agya run -- ARGS          headless agy task on an idle account with quota";

fn command(args: &[String]) -> core::Res<i32> {
    let rest = args.get(1..).unwrap_or_default();
    let name = || rest.first().map(String::as_str).ok_or("give the account name; see: agya help");
    match args.first().map(String::as_str) {
        None => ui::start()?,
        Some("help" | "--help" | "-h") => println!("{HELP}"),
        Some("add") => {
            let name = match rest.first() {
                Some(name) => name.clone(),
                None => core::next_name()?,
            };
            core::add(&name)?;
            println!("Added {name}. Next: agya browser {name}, then agya login {name}");
        }
        Some("browser") => {
            core::open_browser(name()?)?;
            println!("Opened the browser profile for {}.", name()?);
        }
        Some("login") => {
            let info = core::login(name()?)?;
            println!("{}: {}", name()?, info.status);
            return Ok(i32::from(info.status != core::OK && info.status != core::EXHAUSTED));
        }
        Some("session") => {
            let name = name()?;
            let dir = match rest.iter().position(|a| a == "--dir") {
                Some(i) => PathBuf::from(rest.get(i + 1).ok_or("--dir needs a folder")?),
                None => std::env::current_dir().map_err(|e| e.to_string())?,
            };
            if rest.iter().any(|a| a == "--window") {
                core::session_window(name, &dir)?;
            } else {
                return core::session(name, &dir);
            }
        }
        Some("use") => core::set_preferred(name()?)?,
        Some("note") => core::set_label(name()?, &rest[1..].join(" "))?,
        Some("status") => {
            if !rest.iter().any(|a| a == "--cached") {
                for name in core::with_state(|s| s.accounts.keys().cloned().collect::<Vec<_>>())? {
                    core::check(&name, "gemini")?;
                }
            }
            print!("{}", core::with_state(|s| core::ledger(s))?);
        }
        Some("run") => {
            let rest = if rest.first().is_some_and(|a| a == "--") { &rest[1..] } else { rest };
            return core::run(rest);
        }
        Some(other) => return Err(format!("unknown command: {other}; see: agya help")),
    }
    Ok(0)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match command(&args) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("agya: {error}");
            ExitCode::from(2)
        }
    }
}
