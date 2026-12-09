mod backup;
mod core;
mod host;
mod ui;
mod web;

use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "agya: several Google accounts for Antigravity (agy)

  agya                      open the terminal screen
  agya add [NAME]           add an account
  agya browser NAME         open the account's Chrome profile
  agya login NAME           sign in to AGY yourself
  agya session NAME [--dir FOLDER] [--window] [--task TEXT] [--mode MODE]
                            interactive AGY on that account; a task starts
                            in plan mode unless --mode says otherwise
  agya use NAME             make tasks use this account first
  agya note NAME TEXT       remember which account this is
  agya conversations [NAME] list saved conversations (shared by all accounts)
  agya session NAME --conversation ID   (or --last for the newest one)
                            continue that conversation on this account
  agya share                share conversations between all accounts (automatic
                            for new work; run once for accounts you already use)
  agya terminal             show which terminal new windows use
  agya terminal set 'CMD'   use another, e.g. 'xfce4-terminal -x'
  agya terminal reset       go back to the system default
  agya status [--cached]    quota for every account
  agya run [--account NAME] -- ARGS
                            headless agy task on an idle account with quota
  agya web [--port N] [--listen IP|tailscale] [--dir FOLDER] [--new-token]
                            web page (installable app) showing the running
                            sessions live; type into them from there too
  agya export FILE          save all AGY sign-ins to a passphrase-protected file
  agya import FILE          restore them, for example after a reinstall";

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
            let split = rest.iter().position(|a| a == "--").unwrap_or(rest.len());
            let (mut dir, mut window, mut task, mut mode, mut conversation) = (None, false, None, None, None);
            let mut last = false;
            let mut options = rest[1..split.max(1)].iter();
            while let Some(option) = options.next() {
                let mut value = || options.next().cloned().ok_or(format!("{option} needs a value"));
                match option.as_str() {
                    "--window" => window = true,
                    "--dir" => dir = Some(PathBuf::from(value()?)),
                    "--task" => task = Some(value()?),
                    "--mode" => mode = Some(value()?),
                    "--conversation" => conversation = Some(value()?),
                    "--last" => last = true,
                    other => return Err(format!("unknown option: {other}")),
                }
            }
            let dir = match dir {
                Some(dir) => dir,
                None => std::env::current_dir().map_err(|e| e.to_string())?,
            };
            let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
            let mut agy: Vec<String> = rest.get(split + 1..).unwrap_or_default().to_vec();
            if last && conversation.is_none() {
                conversation = Some(core::latest_conversation().ok_or("there is no saved conversation yet")?);
            }
            if let Some(id) = conversation {
                if !core::valid_conversation_id(&id) {
                    return Err("a conversation ID has only letters a-f, digits and dashes; see: agya conversations".into());
                }
                agy.extend(["--conversation".into(), id]);
            }
            if let Some(task) = task {
                agy.extend(["--mode".into(), mode.take().unwrap_or_else(|| "plan".into()), "-i".into(), task]);
            }
            if let Some(mode) = mode {
                agy.extend(["--mode".into(), mode]);
            }
            if window {
                core::session_window(name, &dir, &agy)?;
                println!("Opened a window for {name}.");
            } else {
                let (code, used) = core::session(name, &dir, &agy)?;
                if let Some(id) = used {
                    println!("\nConversation: {id}");
                    println!("Continue it on another account: agya session ACCOUNT --conversation {id}");
                    println!("or the same one again with: agya session ACCOUNT --last");
                }
                return Ok(code);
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
            let (only, rest) = match rest.first().map(String::as_str) {
                Some("--account") => (Some(rest.get(1).ok_or("--account needs a name")?.as_str()), &rest[2..]),
                _ => (None, rest),
            };
            let rest = if rest.first().is_some_and(|a| a == "--") { &rest[1..] } else { rest };
            return core::run(rest, only);
        }
        Some("conversations") => return core::list_conversations(rest.first().map(String::as_str)),
        Some("share") => {
            let mut failed = 0;
            for name in core::with_state(|s| s.accounts.keys().cloned().collect::<Vec<_>>())? {
                match core::share_conversations(&name, false) {
                    Ok(()) => println!("{name}: shared"),
                    Err(error) => {
                        failed += 1;
                        println!("{name}: {error}");
                    }
                }
            }
            return Ok(i32::from(failed > 0));
        }
        Some("terminal") => match rest.first().map(String::as_str) {
            None => {
                let (command, why) = core::default_terminal("agya")?;
                println!("New windows use: {}\nChosen by: {why}", command.join(" "));
            }
            Some("set") => {
                core::set_terminal(&rest[1..].join(" "))?;
                println!("Saved. Check with: agya terminal");
            }
            Some("reset") => {
                core::set_terminal("")?;
                println!("Back to the system default.");
            }
            Some(_) => return Err("use: agya terminal, agya terminal set \"CMD\", or agya terminal reset".into()),
        },
        Some("web") => {
            let (mut addresses, mut port, mut dir, mut new) = (Vec::new(), 8765u16, None, false);
            let mut options = rest.iter();
            while let Some(option) = options.next() {
                let mut value = || options.next().cloned().ok_or(format!("{option} needs a value"));
                match option.as_str() {
                    "--port" => port = value()?.parse().map_err(|_| "--port needs a number")?,
                    "--listen" => {
                        let value = value()?;
                        addresses.push(if value == "tailscale" {
                            core::tailscale_ip()?
                        } else {
                            value.parse().map_err(|_| "--listen needs an IP address or 'tailscale'")?
                        });
                    }
                    "--dir" => dir = Some(PathBuf::from(value()?)),
                    "--new-token" => new = true,
                    other => return Err(format!("unknown option: {other}")),
                }
            }
            let dir = match dir {
                Some(dir) => dir,
                None => std::env::current_dir().map_err(|e| e.to_string())?,
            };
            if addresses.is_empty() || !addresses.iter().any(|a| a.is_loopback()) {
                addresses.insert(0, std::net::IpAddr::from([127, 0, 0, 1]));
            }
            return web::serve(&addresses, port, std::path::absolute(dir).map_err(|e| e.to_string())?, new);
        }
        Some("export") => {
            let file = PathBuf::from(rest.first().ok_or("give a file name, for example: agya export agya-backup.gpg")?);
            let count = backup::export(&file)?;
            println!("Saved {count} account(s) to {}.", file.display());
            println!("It holds live sign-ins: keep it private, and remember the passphrase.");
        }
        Some("import") => {
            let file = PathBuf::from(rest.first().ok_or("give the export file")?);
            let (added, kept) = backup::import(&file)?;
            println!("Added: {}", if added.is_empty() { "none".into() } else { added.join(", ") });
            if !kept.is_empty() {
                println!("Left unchanged (already here): {}", kept.join(", "));
            }
            println!("Check them with: agya status");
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
