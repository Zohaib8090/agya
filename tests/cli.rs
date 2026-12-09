use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::Duration;

// Behaves like agy: quota and sign-in come from files inside $HOME.
const FAKE: &str = r#"#!/bin/sh
if [ "$1" = usage ]; then
  if [ -f "$HOME/two_groups" ]; then
    printf '{"command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"remaining_fraction":0}]},{"name":"Other Models","buckets":[{"remaining_fraction":0.5}]}]}}}'
    exit 0
  fi
  [ -f "$HOME/left" ] || { echo "Error: Please sign in to view account usage." >&2; exit 1; }
  printf '{"command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"remaining_fraction":%s,"reset_time":"2026-12-12T15:00:00Z"}]}]}}}' "$(cat "$HOME/left")"
elif [ "$1" = conversations ]; then
  printf 'Total conversations: 2 (disk 3 MB)\n\nID  SIZE  MODIFIED  STATE  TITLE\n11111111-1111-1111-1111-111111111111  1.0 MB    2026-12-06 09:51  idle    First talk\n22222222-2222-2222-2222-222222222222  2.0 MB    2026-12-07 17:58  idle    Second talk\n'
elif [ "$1" != -p ]; then
  echo "$*" > "$HOME/args"
  echo "$PWD $DBUS_SESSION_BUS_ADDRESS" > "$HOME/session"
elif [ -f "$HOME/runs_out" ]; then echo 0 > "$HOME/left"; echo "quota reached" >&2; exit 1
elif [ -f "$HOME/empty" ]; then echo '{"status":"SUCCESS","response":"  "}'
elif [ -f "$HOME/denied" ]; then echo '{"status":"SUCCESS","response":"","denied_actions":[{"action":"command"}]}'
else a="${HOME%/home}"; echo "done in ${a##*/}"
fi
"#;

struct Setup(PathBuf);

impl Setup {
    fn new(test: &str) -> Setup {
        let root = std::env::temp_dir().join(format!("agya-{}-{test}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        script(&root.join("agy"), FAKE);
        Setup(root)
    }
    fn call(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_agya"))
            .args(args)
            .env("AGY_BIN", self.0.join("agy"))
            .env("AGY_ACCOUNTS_DIR", self.0.join("data"))
            .env("AGYA_TERMINAL", self.0.join("terminal"))
            .env("PATH", format!("{}:{}", self.0.display(), std::env::var("PATH").unwrap()))
            .output()
            .unwrap()
    }
    fn code(&self, args: &[&str]) -> i32 {
        self.call(args).status.code().unwrap()
    }
    fn out(&self, args: &[&str]) -> String {
        String::from_utf8(self.call(args).stdout).unwrap()
    }
    fn home(&self, name: &str) -> PathBuf {
        self.0.join("data/accounts").join(name).join("home")
    }
    fn account(&self, name: &str, left: Option<&str>, flag: Option<&str>) {
        assert_eq!(self.code(&["add", name]), 0);
        if let Some(left) = left {
            fs::write(self.home(name).join("left"), left).unwrap();
        }
        if let Some(flag) = flag {
            fs::write(self.home(name).join(flag), "1").unwrap();
        }
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn script(path: &PathBuf, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

const PLAN: [&str; 6] = ["run", "--", "-p", "hi", "--mode", "plan"];

#[test]
fn folders_private_and_names_checked() {
    let s = Setup::new("names");
    s.account("a", None, None);
    for dir in ["data", "data/accounts/a", "data/accounts/a/home"] {
        assert_eq!(fs::metadata(s.0.join(dir)).unwrap().permissions().mode() & 0o777, 0o700);
    }
    for bad in ["../x", "A", "", "a/b"] {
        assert_eq!(s.code(&["add", bad]), 2);
    }
    assert!(s.out(&["add"]).contains("acc01"));
}

#[test]
fn status_and_notes() {
    let s = Setup::new("status");
    s.account("a", Some("0"), None);
    s.account("b", Some("0.5"), None);
    s.account("c", None, None);
    assert_eq!(s.code(&["note", "b", "work", "mail"]), 0);
    let out = s.out(&["status"]);
    assert!(out.contains("| a | quota used up | 0% |"), "{out}");
    assert!(out.contains("| b | ready | 50% |"), "{out}");
    assert!(out.contains("work mail"), "note must survive a check: {out}");
    assert!(out.contains("| c | sign-in needed |"), "{out}");
    assert_eq!(fs::read_to_string(s.0.join("data/accounts.md")).unwrap(), out);
}

#[test]
fn run_skips_unusable_and_honours_preferred() {
    let s = Setup::new("pick");
    s.account("a", Some("0"), None);
    s.account("b", None, None);
    s.account("c", Some("0.4"), None);
    s.account("d", Some("0.4"), None);
    assert_eq!(s.out(&PLAN).trim(), "done in c");
    assert_eq!(s.code(&["use", "d"]), 0);
    assert_eq!(s.out(&PLAN).trim(), "done in d");
}

#[test]
fn only_read_only_tasks_move_on() {
    let s = Setup::new("move");
    s.account("a", Some("0.1"), Some("runs_out"));
    s.account("b", Some("0.9"), None);
    assert_eq!(s.out(&PLAN).trim(), "done in b");
    fs::write(s.home("a").join("left"), "0.1").unwrap();
    let write = s.call(&["run", "--", "-p", "hi", "--mode", "accept-edits"]);
    assert!(!write.status.success());
    assert!(String::from_utf8_lossy(&write.stderr).contains("not repeated"));
    assert!(write.stdout.is_empty());
}

#[test]
fn refusals() {
    let s = Setup::new("refuse");
    s.account("a", Some("0"), None);
    assert_eq!(s.code(&PLAN), 3);
    assert_eq!(s.code(&["run", "--", "--dangerously-skip-permissions"]), 2);
    assert_eq!(s.code(&["login", "a"]), 2, "login needs a person at a terminal");
    assert_eq!(s.code(&[]), 2, "screen needs a terminal");
}

#[test]
fn denied_action_is_not_success() {
    let s = Setup::new("denied");
    s.account("a", Some("0.5"), Some("denied"));
    assert_eq!(s.code(&PLAN), 4);
}

#[test]
fn sessions_are_separate_and_keep_accounts_busy() {
    let s = Setup::new("session");
    s.account("a", Some("0.5"), None);
    s.account("b", Some("0.5"), None);
    assert_eq!(s.code(&["session", "a", "--dir", s.0.to_str().unwrap()]), 0);
    let seen = fs::read_to_string(s.home("a").join("session")).unwrap();
    assert_eq!(seen.trim(), format!("{} unix:path=/nonexistent", s.0.display()));
    assert!(!s.home("b").join("session").exists());

    // A session that stays open: `run` must leave that account alone.
    let slow = FAKE.replace(r#"echo "$*" > "$HOME/args""#, "sleep 3");
    script(&s.0.join("agy"), &slow);
    script(&s.0.join("terminal"), "#!/bin/sh\nexec \"$@\"\n");
    assert_eq!(s.code(&["session", "a", "--window", "--dir", "/"]), 0);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(s.out(&PLAN).trim(), "done in b");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(s.out(&PLAN).trim(), "done in a");
}

#[test]
fn chosen_account_only() {
    let s = Setup::new("chosen");
    s.account("a", Some("0.5"), None);
    s.account("b", Some("0.5"), None);
    s.account("c", Some("0"), None);
    let on = |name| s.call(&["run", "--account", name, "--", "-p", "hi", "--mode", "plan"]);
    assert_eq!(String::from_utf8(on("b").stdout).unwrap().trim(), "done in b");
    assert_eq!(on("c").status.code(), Some(3));
    assert_eq!(on("zz").status.code(), Some(2));
}

#[test]
fn window_session_receives_task() {
    let s = Setup::new("task");
    s.account("a", Some("0.5"), None);
    script(&s.0.join("terminal"), "#!/bin/sh\nexec \"$@\"\n");
    assert_eq!(s.code(&["session", "a", "--window", "--dir", "/", "--task", "check this; $(x)"]), 0);
    std::thread::sleep(Duration::from_secs(1));
    let args = fs::read_to_string(s.home("a").join("args")).unwrap();
    assert_eq!(args.trim(), "--mode plan -i check this; $(x)");
    assert_eq!(s.code(&["session", "a", "--", "--dangerously-skip-permissions"]), 2);
}

#[test]
fn cached_status_does_not_ask_agy() {
    let s = Setup::new("cached");
    s.account("a", Some("0.5"), None);
    s.out(&["status"]);
    fs::remove_file(s.0.join("agy")).unwrap();
    let out = s.call(&["status", "--cached"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("| a | ready | 50% |"));
}

#[test]
fn empty_answer_alone_is_not_success() {
    let s = Setup::new("empty");
    s.account("a", Some("0.5"), Some("empty"));
    let out = s.call(&PLAN);
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&out.stderr).contains("empty answer"));
}

#[test]
fn model_chooses_the_quota_group() {
    let s = Setup::new("groups");
    s.account("a", None, Some("two_groups"));
    assert_eq!(s.code(&PLAN), 3, "Gemini quota is used up");
    assert_eq!(s.out(&["run", "--", "-p", "hi", "--model", "claude-x"]).trim(), "done in a");
}

#[test]
fn run_needs_arguments() {
    let s = Setup::new("noargs");
    assert_eq!(s.code(&["run"]), 2);
    assert_eq!(s.code(&["run", "--"]), 2);
}

#[test]
fn browser_uses_the_account_profile() {
    let s = Setup::new("browser");
    let seen = s.0.join("chrome-args");
    script(&s.0.join("google-chrome-stable"), &format!("#!/bin/sh\necho \"$*\" > '{}'\n", seen.display()));
    s.account("a", None, None);
    assert_eq!(s.code(&["browser", "a"]), 0);
    std::thread::sleep(Duration::from_secs(1));
    let args = fs::read_to_string(&seen).unwrap();
    assert!(args.contains(&format!("--user-data-dir={}", s.0.join("data/accounts/a/chrome").display())), "{args}");
    assert!(!args.contains("remote-debugging"), "{args}");
    assert_eq!(s.code(&["browser", "zz"]), 2);
}

/// Run agya inside a pseudo-terminal, as the owner would.
fn at_terminal(s: &Setup, data: &str, args: &str) -> bool {
    Command::new("script")
        .args(["-qec", &format!("'{}' {args}", env!("CARGO_BIN_EXE_agya")), "/dev/null"])
        .env("AGY_ACCOUNTS_DIR", s.0.join(data))
        .env("AGYA_GPG", s.0.join("gpg"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
        .status
        .success()
}

// Stands in for gpg: no real encryption, only the same arguments.
const FAKE_GPG: &str = r#"#!/bin/sh
case "$*" in
  *--symmetric*) for last; do :; done; cat > "$last" ;;
  *--decrypt*) for last; do :; done; cat "$last" ;;
esac
"#;

#[test]
fn export_and_import_restore_accounts() {
    let s = Setup::new("backup");
    script(&s.0.join("gpg"), FAKE_GPG);
    s.account("a", None, None);
    s.account("b", None, None);
    assert_eq!(s.code(&["note", "a", "work"]), 0);
    for name in ["a", "b"] {
        let gemini = s.home(name).join(".gemini");
        fs::create_dir_all(gemini.join("log")).unwrap();
        fs::write(gemini.join("signin"), format!("test value {name}")).unwrap();
        fs::write(gemini.join("log/old"), "skip me").unwrap();
    }
    let file = s.0.join("backup.gpg");
    let path = file.display();
    assert!(at_terminal(&s, "data", &format!("export '{path}'")));
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!at_terminal(&s, "data", &format!("export '{path}'")), "must not overwrite");

    assert!(at_terminal(&s, "new", &format!("import '{path}'")));
    let restored = s.0.join("new/accounts/a/home/.gemini");
    assert_eq!(fs::read_to_string(restored.join("signin")).unwrap(), "test value a");
    assert!(!restored.join("log").exists());
    assert!(fs::read_to_string(s.0.join("new/accounts.md")).unwrap().contains("work"));

    fs::write(restored.join("signin"), "newer").unwrap();
    assert!(at_terminal(&s, "new", &format!("import '{path}'")));
    assert_eq!(fs::read_to_string(restored.join("signin")).unwrap(), "newer", "existing accounts stay");
    assert_eq!(fs::read_dir(s.0.join("new")).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("import-")).count(), 0);
}

#[test]
fn backup_needs_a_person_at_a_terminal() {
    let s = Setup::new("noterm");
    assert_eq!(s.code(&["export", "x.gpg"]), 2);
    assert_eq!(s.code(&["import", "x.gpg"]), 2);
}

fn without_override(s: &Setup, args: &[&str], extra: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agya"));
    command
        .args(args)
        .env_remove("AGYA_TERMINAL")
        .env_remove("TMUX")
        .env_remove("TERMINAL")
        .env("XDG_CURRENT_DESKTOP", "none")
        .env("HOME", &s.0)
        .env("AGY_BIN", s.0.join("agy"))
        .env("AGY_ACCOUNTS_DIR", s.0.join("data"))
        .env("PATH", format!("{}:/usr/bin:/bin", s.0.display()));
    for (k, v) in extra {
        command.env(k, v);
    }
    command.output().unwrap()
}

#[test]
fn terminal_choice_follows_the_system_and_the_user() {
    let s = Setup::new("terminal");
    let shown = |extra: &[(&str, &str)]| String::from_utf8(without_override(&s, &["terminal"], extra).stdout).unwrap();
    script(&s.0.join("xdg-terminal-exec"), "#!/bin/sh\nexec \"$@\"\n");
    assert!(shown(&[]).contains("xdg-terminal-exec (system default)"), "{}", shown(&[]));
    fs::remove_file(s.0.join("xdg-terminal-exec")).unwrap();

    script(&s.0.join("myterm"), "#!/bin/sh\nexec \"$@\"\n");
    let out = shown(&[("TERMINAL", "myterm")]);
    assert!(out.contains("myterm -e") && out.contains("$TERMINAL"), "{out}");

    let desktop = s.0.join(".config");
    fs::create_dir_all(&desktop).unwrap();
    fs::write(desktop.join("kdeglobals"), "[General]\nTerminalApplication=myterm\n").unwrap();
    let out = shown(&[("XDG_CURRENT_DESKTOP", "KDE")]);
    assert!(out.contains("KDE default") && out.contains("myterm"), "{out}");

    assert!(without_override(&s, &["terminal", "set", "myterm", "-x"], &[]).status.success());
    let out = shown(&[("TERMINAL", "other")]);
    assert!(out.contains("myterm -x") && out.contains("your setting"), "{out}");
    assert_eq!(without_override(&s, &["terminal", "set", "nonexistent-term"], &[]).status.code(), Some(2));
    assert!(without_override(&s, &["terminal", "reset"], &[]).status.success());
    assert!(!s.0.join("data/terminal").exists());
}

#[test]
fn window_opens_in_the_chosen_terminal() {
    let s = Setup::new("chosenterm");
    s.account("a", Some("0.5"), None);
    script(&s.0.join("myterm"), "#!/bin/sh\nprintf \"%s\\n\" \"$1\" > \"$HOME/terminal-used\"\nshift\nexec \"$@\"\n");
    let out = without_override(&s, &["session", "a", "--window", "--dir", "/"], &[("TERMINAL", "myterm")]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    // The window starts on its own; wait for it instead of guessing a delay.
    let used = s.0.join("terminal-used");
    let seen = (0..100)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            fs::read_to_string(&used).ok().filter(|text| !text.trim().is_empty())
        })
        .unwrap_or_default();
    assert_eq!(seen.trim(), "-e");
}

/// A fake terminal: a program named like a real one that starts `agya` inside it, as a window would.
fn inside(s: &Setup, name: &str, args: &str, extra: &[(&str, &str)]) -> Output {
    script(&s.0.join(name), &format!("#!/bin/sh\n{} {args}\n", env!("CARGO_BIN_EXE_agya")));
    let mut command = Command::new(s.0.join(name));
    command
        .env_remove("AGYA_TERMINAL")
        .env_remove("TMUX")
        .env_remove("TERMINAL")
        .env("XDG_CURRENT_DESKTOP", "KDE")
        .env("XDG_DATA_DIRS", s.0.join("share"))
        .env("HOME", &s.0)
        .env("AGY_BIN", s.0.join("agy"))
        .env("AGY_ACCOUNTS_DIR", s.0.join("data"))
        .env("PATH", format!("{}:/usr/bin:/bin", s.0.display()));
    for (k, v) in extra {
        command.env(k, v);
    }
    command.output().unwrap()
}

#[test]
fn follows_the_terminal_it_runs_in() {
    let s = Setup::new("ancestor");
    fs::create_dir_all(s.0.join(".config")).unwrap();
    fs::write(s.0.join(".config/kdeglobals"), "TerminalApplication=konsole\n").unwrap();
    script(&s.0.join("konsole"), "#!/bin/sh\n");
    // Inside xterm, even though the desktop setting names konsole.
    let out = String::from_utf8(inside(&s, "xterm", "terminal", &[]).stdout).unwrap();
    assert!(out.contains("xterm -e") && out.contains("the terminal you are in"), "{out}");
}

#[test]
fn unknown_terminal_is_reported_not_replaced() {
    let s = Setup::new("unknownterm");
    s.account("a", Some("0.5"), None);
    fs::create_dir_all(s.0.join("share/applications")).unwrap();
    fs::write(s.0.join("share/applications/zterm.desktop"), "[Desktop Entry]\nExec=/opt/zterm %U\nCategories=System;TerminalEmulator;\n").unwrap();
    script(&s.0.join("konsole"), "#!/bin/sh\ntouch \"$HOME/konsole-opened\"\n");
    let out = inside(&s, "zterm", "session a --window --dir /", &[]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("zterm") && err.contains("key h"), "{err}");
    std::thread::sleep(Duration::from_secs(1));
    assert!(!s.0.join("konsole-opened").exists(), "must not open another terminal");
}

fn cli(s: &Setup, name: &str) -> PathBuf {
    s.home(name).join(".gemini/antigravity-cli")
}

#[test]
fn conversations_are_shared_between_accounts() {
    let s = Setup::new("share");
    s.account("a", Some("0.5"), None);
    s.account("b", Some("0.5"), None);
    // Both accounts already have their own conversations (the situation before sharing existed).
    for (name, id) in [("a", "one"), ("b", "two")] {
        let dir = cli(&s, name);
        let _ = fs::remove_file(dir.join("conversations"));
        fs::remove_dir_all(dir.join("conversations")).ok();
        fs::create_dir_all(dir.join("conversations")).unwrap();
        fs::write(dir.join("conversations").join(id), format!("from {name}")).unwrap();
        fs::remove_file(dir.join("conversation_summaries.db")).ok();
        fs::write(dir.join("conversation_summaries.db"), format!("index {name}")).unwrap();
    }
    let out = s.out(&["share"]);
    assert!(out.contains("a: shared") && out.contains("b: shared"), "{out}");
    for name in ["a", "b"] {
        let dir = cli(&s, name);
        assert_eq!(fs::read_to_string(dir.join("conversations/one")).unwrap(), "from a");
        assert_eq!(fs::read_to_string(dir.join("conversations/two")).unwrap(), "from b");
        assert!(fs::symlink_metadata(dir.join("conversations")).unwrap().file_type().is_symlink());
        assert!(fs::read_link(dir.join("conversations")).unwrap().is_relative());
    }
    // A conversation written through one account is there for the other.
    fs::write(cli(&s, "a").join("conversations/new"), "x").unwrap();
    assert!(cli(&s, "b").join("conversations/new").exists());
    // One index wins; the other is kept aside, not deleted.
    assert_eq!(fs::read_to_string(cli(&s, "a").join("conversation_summaries.db")).unwrap(), "index a");
    assert_eq!(fs::read_to_string(cli(&s, "b").join("conversation_summaries.db.before-sharing")).unwrap(), "index b");
    // Sign-in files stay separate and running again changes nothing.
    assert!(!fs::symlink_metadata(cli(&s, "a").join("antigravity-oauth-token")).is_ok_and(|m| m.file_type().is_symlink()));
    assert!(s.out(&["share"]).contains("a: shared"));
    assert_eq!(fs::read_to_string(cli(&s, "b").join("conversations/two")).unwrap(), "from b");
}

#[test]
fn shared_conversations_survive_export_and_import() {
    let s = Setup::new("sharebackup");
    script(&s.0.join("gpg"), FAKE_GPG);
    s.account("a", None, None);
    s.account("b", None, None);
    fs::create_dir_all(cli(&s, "a").join(".")).unwrap();
    fs::write(cli(&s, "a").join("conversations/talk"), "hello").unwrap();
    fs::write(cli(&s, "a").join("antigravity-oauth-token"), "test value a").unwrap();
    fs::write(cli(&s, "b").join("antigravity-oauth-token"), "test value b").unwrap();
    let file = s.0.join("c.gpg");
    assert!(at_terminal(&s, "data", &format!("export '{}'", file.display())));
    assert!(at_terminal(&s, "fresh", &format!("import '{}'", file.display())));
    let restored = s.0.join("fresh/accounts/b/home/.gemini/antigravity-cli");
    assert_eq!(fs::read_to_string(restored.join("conversations/talk")).unwrap(), "hello");
    assert_eq!(fs::read_to_string(restored.join("antigravity-oauth-token")).unwrap(), "test value b");
}

#[test]
fn continue_a_conversation_on_another_account() {
    let s = Setup::new("continue");
    s.account("a", Some("0.5"), None);
    s.account("b", Some("0.5"), None);
    let id = "00000000-1111-2222-3333-444444444444";
    assert_eq!(s.code(&["session", "b", "--dir", s.0.to_str().unwrap(), "--conversation", id]), 0);
    let args = fs::read_to_string(s.home("b").join("args")).unwrap();
    assert_eq!(args.trim(), format!("--conversation {id}"));
    assert_eq!(s.code(&["session", "b", "--conversation", "x; rm -rf /"]), 2, "only a plain ID is accepted");
    assert_eq!(s.code(&["session", "b", "--conversation", "--"]), 2);
    // The list command goes through agy for that account.
    assert_eq!(s.code(&["conversations", "b"]), 0);
    assert_eq!(s.code(&["conversations", "zz"]), 2);
}

#[test]
fn session_reports_and_repeats_the_conversation() {
    let s = Setup::new("lastconv");
    s.account("a", Some("0.5"), None);
    s.account("b", Some("0.5"), None);
    let dir = s.0.join("data/shared/antigravity-cli/conversations");
    let old = "00000000-0000-0000-0000-000000000001";
    fs::write(dir.join(format!("{old}.db")), "x").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let new = "00000000-0000-0000-0000-000000000002";
    // The fake agy writes a conversation during the session.
    let fake = fs::read_to_string(s.0.join("agy")).unwrap().replace(
        r#"echo "$*" > "$HOME/args""#,
        &format!(r#"echo "$*" > "$HOME/args"; echo x > "{}/{new}.db""#, dir.display()),
    );
    script(&s.0.join("agy"), &fake);
    let out = s.out(&["session", "a", "--dir", s.0.to_str().unwrap()]);
    assert!(out.contains(&format!("Conversation: {new}")), "{out}");
    assert!(!out.contains(old));
    // --last continues the newest one on another account.
    assert_eq!(s.code(&["session", "b", "--dir", s.0.to_str().unwrap(), "--last"]), 0);
    assert_eq!(fs::read_to_string(s.home("b").join("args")).unwrap().trim(), format!("--conversation {new}"));
}

#[test]
fn screen_lists_conversations_and_continues_one_on_another_account() {
    let s = Setup::new("convscreen");
    s.account("a", Some("0.5"), None);
    s.account("b", Some("0.5"), None);
    let keys = "(sleep 1; printf '\\033[C'; sleep 1; printf '\\r'; sleep 1; printf 'j'; sleep 1; printf '\\r'; sleep 2; printf 'q'; sleep 1; printf 'q')";
    let run = format!(
        "{keys} | script -qec \"stty rows 30 cols 110; '{}'\" /dev/null > /dev/null",
        env!("CARGO_BIN_EXE_agya")
    );
    let status = Command::new("sh")
        .args(["-c", &run])
        .env("TERM", "xterm")
        .env("AGY_BIN", s.0.join("agy"))
        .env("AGY_ACCOUNTS_DIR", s.0.join("data"))
        .env("AGYA_TERMINAL", s.0.join("terminal"))
        .status()
        .unwrap();
    assert!(status.success());
    // Right arrow on a, Enter on the newest conversation, Down to account b, Enter.
    let args = fs::read_to_string(s.home("b").join("args")).unwrap();
    assert_eq!(args.trim(), "--conversation 22222222-2222-2222-2222-222222222222");
    assert!(!s.home("a").join("args").exists());
}

fn unbase64(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::new();
    for chunk in text.trim().as_bytes().chunks(4) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &c)| if c == b'=' { n } else { n | (u32::from(value(c)) << (18 - 6 * i)) });
        let keep = chunk.iter().filter(|&&c| c != b'=').count() - 1;
        out.extend_from_slice(&n.to_be_bytes()[1..1 + keep]);
    }
    out
}

fn http(port: u16, request: &str, body: &[u8]) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(format!("{request}\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut out = Vec::new();
    stream.read_to_end(&mut out).unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

/// Stops a helper process even when the test fails.
struct Running(std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Read a live stream until the decoded screen output contains `want`.
fn screen_until(reader: &mut impl std::io::BufRead, seen: &mut String, want: &str) -> bool {
    let mut line = String::new();
    while !seen.contains(want) {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return false;
        }
        if let Some(data) = line.strip_prefix("data: ") {
            if data.trim() == "ended" {
                seen.push_str("[ended]");
            } else if !data.trim().chars().all(|c| c.is_ascii_digit() || c == ' ') {
                seen.push_str(&String::from_utf8_lossy(&unbase64(data)));
            }
        }
    }
    true
}

#[test]
fn web_page_shows_and_types_into_a_live_session() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let s = Setup::new("web");
    s.account("a", Some("0.5"), None);
    script(&s.0.join("agy"), "#!/bin/sh\necho \"hello from agy\"\nread line\necho \"got $line\"\n[ -t 0 ] && echo \"in a terminal\"\necho \"size $(stty size)\"\n");
    let start = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_agya"))
            .args(args)
            .env("AGY_BIN", s.0.join("agy"))
            .env("AGY_ACCOUNTS_DIR", s.0.join("data"))
            .env("AGYA_TERMINAL", s.0.join("terminal"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut session = Running(start(&["session", "a", "--dir", s.0.to_str().unwrap()]));
    let live = s.0.join("data/live");
    let found = (0..50).find_map(|_| {
        std::thread::sleep(Duration::from_millis(100));
        fs::read_dir(&live).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "json"))
    });
    let about = found.expect("the session must be listed");
    let id = about.file_stem().unwrap().to_string_lossy().into_owned();
    assert!(id.starts_with("a-"), "{id}");
    assert_eq!(fs::metadata(&live).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(about.with_extension("sock")).unwrap().permissions().mode() & 0o777, 0o600);

    let mut web = Running(start(&["web", "--port", "0"]));
    let mut printed = BufReader::new(web.0.stdout.take().unwrap());
    let mut link = String::new();
    while !link.contains("/?t=") {
        link.clear();
        assert!(printed.read_line(&mut link).unwrap() > 0, "agya web must print its link");
    }
    let link = link.trim().strip_prefix("http://127.0.0.1:").unwrap().to_string();
    let (port, token) = link.split_once("/?t=").unwrap();
    let port: u16 = port.parse().unwrap();
    assert_eq!(token.len(), 64);
    assert_eq!(fs::metadata(s.0.join("data/web-token")).unwrap().permissions().mode() & 0o777, 0o600);
    let cookie = format!("Cookie: agya={token}");

    // Without the token: the page's files only, nothing live.
    assert!(http(port, "GET /api/state HTTP/1.1", b"").starts_with("HTTP/1.1 401"));
    assert!(http(port, &format!("GET /api/state HTTP/1.1\r\nCookie: agya={}", "0".repeat(64)), b"").starts_with("HTTP/1.1 401"));
    assert!(!http(port, "GET /?t=wrong HTTP/1.1", b"").contains("Set-Cookie"));
    for file in ["/", "/manifest.webmanifest", "/sw.js", "/xterm.js", "/icon-512.png"] {
        assert!(http(port, &format!("GET {file} HTTP/1.1"), b"").starts_with("HTTP/1.1 200"), "{file}");
    }
    let opened = http(port, &format!("GET /?t={token} HTTP/1.1"), b"");
    assert!(opened.starts_with("HTTP/1.1 303") && opened.contains("HttpOnly; SameSite=Strict"), "{opened}");

    let state = http(port, &format!("GET /api/state HTTP/1.1\r\n{cookie}"), b"");
    assert!(state.contains(&format!("\"id\":\"{id}\"")) && state.contains("\"account\":\"a\""), "{state}");
    assert!(http(port, &format!("POST /api/input?id={id} HTTP/1.1\r\n{cookie}"), b"x").starts_with("HTTP/1.1 403"));
    assert!(http(port, &format!("GET /api/stream?id=../x HTTP/1.1\r\n{cookie}"), b"").starts_with("HTTP/1.1 404"));

    // Watch the session, type into it from the page, and see it end.
    let mut watch = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    watch.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(watch, "GET /api/stream?id={id} HTTP/1.1\r\n{cookie}\r\n\r\n").unwrap();
    let mut reader = BufReader::new(watch);
    let mut seen = String::new();
    assert!(screen_until(&mut reader, &mut seen, "hello from agy"), "{seen}");
    // The page sizes the session to its own screen.
    let sized = http(port, &format!("POST /api/resize?id={id}&cols=90&rows=20 HTTP/1.1\r\n{cookie}\r\nX-Agya: 1"), b"");
    assert!(sized.starts_with("HTTP/1.1 200"), "{sized}");
    let typed = http(port, &format!("POST /api/input?id={id} HTTP/1.1\r\n{cookie}\r\nX-Agya: 1"), b"web words\r");
    assert!(typed.starts_with("HTTP/1.1 200"), "{typed}");
    assert!(screen_until(&mut reader, &mut seen, "got web words"), "{seen}");
    assert!(screen_until(&mut reader, &mut seen, "in a terminal"), "AGY must get a real terminal: {seen}");
    assert!(screen_until(&mut reader, &mut seen, "size 20 90"), "the page's size must reach AGY: {seen}");
    assert!(screen_until(&mut reader, &mut seen, "[ended]"), "{seen}");

    let mut shown = String::new();
    std::io::Read::read_to_string(&mut session.0.stdout.take().unwrap(), &mut shown).unwrap();
    assert!(session.0.wait().unwrap().success());
    assert!(shown.contains("got web words"), "the terminal shows it too: {shown}");
    assert!(fs::read_dir(&live).unwrap().next().is_none(), "nothing left behind");
    let state = http(port, &format!("GET /api/state HTTP/1.1\r\n{cookie}"), b"");
    assert!(state.contains("\"sessions\":[]"), "{state}");
}
