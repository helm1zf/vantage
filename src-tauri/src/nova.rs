// Nova chat (prototype): the Nova tab talks to the user's own, unmodified Claude Code, installed with
// Anthropic's official installer and signed in through Claude Code's own login. Vantage never sees or stores
// the account: it only starts `claude -p` in the Vantage folder and shows its streamed reply.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Duration,
};
use tauri::{AppHandle, Emitter};

use crate::quiet;

// Where the chat is kept, inside the user's folder (so it moves with the folder, like the rest of Nova's memory).
const CHAT_DIR: &str = "01_user_documents/--usersettings/nova_chat";

// Running replies, one per thread, so Stop can end them.
static RUNS: Mutex<Option<HashMap<String, Child>>> = Mutex::new(None);

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default()
}

// Apps started from Finder get a short PATH; add the places Claude Code, Homebrew and Python live.
fn path_env() -> String {
    let h = home();
    let mut v: Vec<String> = Vec::new();
    if !cfg!(windows) {
        v.extend([h.join(".local/bin").to_string_lossy().to_string(), "/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
    } else {
        v.push(h.join(".local").join("bin").to_string_lossy().to_string());
    }
    if let Ok(p) = std::env::var("PATH") {
        v.push(p);
    }
    v.join(if cfg!(windows) { ";" } else { ":" })
}

pub(crate) fn find_claude() -> Option<PathBuf> {
    let h = home();
    let cands: Vec<PathBuf> = if cfg!(windows) {
        // The native installer puts claude.exe in ~/.local/bin; `npm i -g` puts claude.cmd in %APPDATA%\npm.
        let mut v = vec![h.join(".local").join("bin").join("claude.exe")];
        if let Some(a) = std::env::var_os("APPDATA") { v.push(PathBuf::from(a).join("npm").join("claude.cmd")); }
        v
    } else {
        vec![h.join(".local/bin/claude"), h.join(".claude/local/claude"), "/opt/homebrew/bin/claude".into(), "/usr/local/bin/claude".into()]
    };
    if let Some(p) = cands.into_iter().find(|p| p.is_file()) {
        return Some(p);
    }
    // Windows: whatever `where` finds on the user's PATH (a custom install place).
    if cfg!(windows) {
        let mut w = Command::new("where");
        w.arg("claude");
        if let Ok(o) = quiet(&mut w).output() {
            if let Some(p) = String::from_utf8_lossy(&o.stdout).lines().map(|l| PathBuf::from(l.trim())).find(|p| p.is_file()) { return Some(p); }
        }
    }
    // Last resort: ask a login shell, which knows the user's own PATH.
    if cfg!(target_os = "macos") {
        let o = Command::new("/bin/zsh").args(["-lc", "command -v claude"]).output().ok()?;
        let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
        if p.is_file() { return Some(p); }
    }
    None
}

fn claude_cmd(bin: &Path) -> Command {
    let mut c = Command::new(bin);
    c.env("PATH", path_env());
    // Always the user's own Claude login: no API keys or Claude settings leaking in from wherever Vantage was started.
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy();
        if k.starts_with("CLAUDE") || k.starts_with("ANTHROPIC_") { c.env_remove(k.as_ref()); }
    }
    quiet(&mut c);
    c
}

// What the page shows about the connection. `state` says WHY Claude Code is not ready, so the page can tell the user the right next step:
// "missing" (not installed), "blocked" (the file is there but this computer will not start it), "not_logged_in",
// "check_failed" (the check itself failed or timed out: try again), "update_required" (installed, but older than MIN_CLAUDE), "ready". installed/logged_in keep their old meaning.
#[derive(Serialize, Debug)]
pub struct CliStatus { installed: bool, version: String, logged_in: bool, method: String, plan: String, pub(crate) state: String, pub(crate) detail: String }

// The oldest Claude Code Vantage can start. Per Anthropic's changelog: `--permission-prompts none` came in 2.1.259 and `--agents` taking a
// file path together with `-p` in 2.1.281; older versions either stop at an unknown option or ignore the file.
pub(crate) const MIN_CLAUDE: (u32, u32, u32) = (2, 1, 281);
// "2.1.314 (Claude Code)" -> (2, 1, 314). None when the text does not start with a version.
pub(crate) fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let first = text.split_whitespace().next()?;
    let mut p = first.split('.');
    let v = (p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?.split(['-', '+']).next()?.parse().ok()?);
    Some(v)
}
pub(crate) fn update_message(found: (u32, u32, u32)) -> String {
    let f = |v: (u32, u32, u32)| format!("{}.{}.{}", v.0, v.1, v.2);
    format!("Claude Code must be updated: Vantage needs version {} or newer, and this computer has {}. Update it (run `claude update` in a terminal), then check again.", f(MIN_CLAUDE), f(found))
}
// How long one quick check of Claude Code may take before it counts as "check_failed" (a stuck CLI must never hang Vantage).
pub(crate) const CHECK_LIMIT: Duration = Duration::from_secs(20);

// Outcome of a short command: it ran (with its exit success and its output), it could not be started, or it took too long.
#[derive(Debug, PartialEq)]
pub(crate) enum Probe { Ran { ok: bool, stdout: String }, Start(String), Timeout }

// Plain words for "could not start": the file exists, so the cause is this computer, not a missing install.
pub(crate) fn start_error(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "This computer does not allow Vantage to start Claude Code (permission denied).".to_string(),
        _ => "Claude Code could not be started on this computer.".to_string(),
    }
}

// Drain stdout independently and apply the same deadline to the child and its output.
pub(crate) fn bounded(cmd: &mut Command, limit: Duration) -> Probe {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = match cmd.spawn() { Ok(c) => c, Err(e) => return Probe::Start(start_error(&e)) };
    let so = child.stdout.take();
    let (send, output) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = String::new();
        if let Some(mut pipe) = so { let _ = pipe.read_to_string(&mut stdout); }
        let _ = send.send(stdout);
    });
    let t0 = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return match output.recv_timeout(limit.saturating_sub(t0.elapsed())) {
                Ok(stdout) => Probe::Ran { ok: st.success(), stdout },
                Err(_) => Probe::Timeout,
            },
            Ok(None) if t0.elapsed() >= limit => { let _ = child.kill(); let _ = child.wait(); return Probe::Timeout; }
            Ok(None) => std::thread::sleep(Duration::from_millis(50).min(limit.saturating_sub(t0.elapsed()))),
            Err(e) => return Probe::Start(start_error(&e)),
        }
    }
}

// The connection state of a Claude Code file (None = not installed). Pure in its inputs, so tests can point it at fixture scripts.
pub(crate) fn connection(bin: Option<&Path>, limit: Duration) -> CliStatus {
    let mut s = CliStatus { installed: false, version: String::new(), logged_in: false, method: String::new(), plan: String::new(), state: "missing".into(), detail: "Claude Code is not installed yet.".into() };
    let Some(bin) = bin else { return s };
    s.installed = true;
    match bounded(claude_cmd(bin).arg("--version"), limit) {
        Probe::Start(e) => { s.state = "blocked".into(); s.detail = e; return s; }
        Probe::Timeout => { s.state = "check_failed".into(); s.detail = "Claude Code did not answer in time.".into(); return s; }
        Probe::Ran { ok: false, .. } => { s.state = "check_failed".into(); s.detail = "Claude Code did not start properly.".into(); return s; }
        Probe::Ran { stdout, .. } => s.version = stdout.trim().to_string(),
    }
    // Older than the lowest version that knows every option Vantage passes: say so before anything starts. An unreadable version is not proof of an old one.
    if let Some(v) = parse_version(&s.version).filter(|v| *v < MIN_CLAUDE) {
        s.state = "update_required".into();
        s.detail = update_message(v);
        return s;
    }
    match bounded(claude_cmd(bin).args(["auth", "status"]), limit) {
        Probe::Start(e) => { s.state = "blocked".into(); s.detail = e; }
        Probe::Timeout => { s.state = "check_failed".into(); s.detail = "The sign-in check took too long.".into(); }
        Probe::Ran { stdout, .. } => match serde_json::from_str::<serde_json::Value>(&stdout) {
            Ok(auth) if auth["loggedIn"].is_boolean() => {
                s.logged_in = auth["loggedIn"] == true;
                s.method = auth["authMethod"].as_str().unwrap_or("").to_string();
                s.plan = auth["subscriptionType"].as_str().unwrap_or("").to_string();
                if s.logged_in { s.state = "ready".into(); s.detail = String::new(); }
                else { s.state = "not_logged_in".into(); s.detail = "Claude Code is not signed in yet.".into(); }
            }
            _ => { s.state = "check_failed".into(); s.detail = "Claude Code answered in a way Vantage could not read.".into(); }
        },
    }
    s
}

// Before a named chat or the scheduled Sinta starts: the version of the Claude Code file, checked once per file and change date.
// Only a version known to be too old stops the run (Err with the update message); a check that fails is left to the run itself.
pub(crate) fn version_gate(bin: &Path) -> Result<(), String> {
    static SEEN: Mutex<Option<(PathBuf, Option<std::time::SystemTime>, bool)>> = Mutex::new(None);
    let stamp = fs::metadata(bin).and_then(|m| m.modified()).ok();
    if let Some((p, t, ok)) = SEEN.lock().unwrap().as_ref() { if p == bin && *t == stamp && *ok { return Ok(()); } }
    if let Probe::Ran { ok: true, stdout } = bounded(claude_cmd(bin).arg("--version"), CHECK_LIMIT) {
        if let Some(v) = parse_version(stdout.trim()).filter(|v| *v < MIN_CLAUDE) { return Err(update_message(v)); }
        *SEEN.lock().unwrap() = Some((bin.to_path_buf(), stamp, true));
    }
    Ok(())
}

#[tauri::command]
pub async fn nova_status() -> CliStatus {
    tauri::async_runtime::spawn_blocking(|| connection(find_claude().as_deref(), CHECK_LIMIT))
        .await.unwrap_or_else(|_| connection(None, CHECK_LIMIT))
}

// Anthropic's official installer, exactly as published in the Claude Code docs.
#[tauri::command]
pub async fn nova_install() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let o = if cfg!(windows) {
            quiet(Command::new("powershell").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "irm https://claude.ai/install.ps1 | iex"])).output()
        } else {
            Command::new("/bin/bash").args(["-c", "curl -fsSL https://claude.ai/install.sh | bash"]).env("PATH", path_env()).output()
        }.map_err(|e| e.to_string())?;
        let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        if o.status.success() && find_claude().is_some() { Ok(out) } else { Err(if out.trim().is_empty() { "The installer did not finish.".into() } else { out }) }
    }).await.map_err(|e| e.to_string())?
}

// Claude Code's own sign-in (it opens the Claude login page in the browser). Its messages are forwarded as
// "nova-login" events so the page can show a link if the browser does not open by itself. When the login command ends,
// "nova-login-done" says how it ended. Both events carry the attempt ID so a late exit cannot affect a newer attempt.
#[tauri::command]
pub fn nova_login(app: AppHandle, attempt_id: Option<String>) -> Result<(), String> {
    let bin = find_claude().ok_or("Claude Code is not installed yet.")?;
    let mut child = claude_cmd(&bin).args(["auth", "login", "--claudeai"])
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| start_error(&e))?;
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)].into_iter().flatten() {
        let app = app.clone();
        let attempt_id = attempt_id.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let _ = match &attempt_id {
                    Some(id) => app.emit_to("main", "nova-login", serde_json::json!({"attemptId": id, "line": line})),
                    None => app.emit_to("main", "nova-login", line),
                };
            }
        });
    }
    let done = app.clone();
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        let _ = done.emit_to("main", "nova-login-done", serde_json::json!({"attemptId": attempt_id, "code": code}));
    });
    Ok(())
}

// Claude Code runs in the Vantage package folder (the one with CLAUDE.md and .claude/agents) when the user's
// folder sits inside one, otherwise in the user's folder itself.
pub(crate) fn work_dir(root: &Path) -> PathBuf {
    match root.parent() {
        Some(p) if p.join("CLAUDE.md").is_file() => p.to_path_buf(),
        _ => root.to_path_buf(),
    }
}

// How an agent writes the path of a kit script, relative to where it works: `./--settings/scripts/` when it works in the user folder itself,
// `./<user folder>/--settings/scripts/` when it works in the package folder above it (the installed layout). The chat note names the real form,
// otherwise the agent invents `cd "<folder>" && python3 ...`, which is refused.
pub(crate) fn script_dir_hint(work: &Path, root: &Path) -> String {
    match root.strip_prefix(work) {
        Ok(r) if !r.as_os_str().is_empty() => format!("./{}/--settings/scripts/", r.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/")),
        _ => "./--settings/scripts/".to_string(),
    }
}

// What the agents may do without asking: everything a job search needs. Earlier versions allowed only `ls`, `mkdir` and the kit's own
// scripts, and the agents kept answering "I can't" for ordinary work (installing a Python package, converting a file, reading a CV the
// user keeps in Downloads). It is the user's own computer and their own Claude account, so every tool is allowed by its bare name.
// Bash is NOT here: a bare shell rule let any command run. Shell use is granted per command: the kit's own scripts (script_rules)
// and commands the user approved in a chat card (extra_allowed). Measured with the real CLI (permission mode "default"): a bare
// `Bash` rule ran anything, and `acceptEdits` approved `touch`/`mkdir`-style commands with no rule at all.
const ALLOWED: &[&str] = &["Read", "Write", "Edit", "Glob", "Grep", "Task", "Agent", "TodoWrite", "WebSearch", "WebFetch"];
// The kit's script inventory: the one source of truth for which scripts the agents may run (kit/_TEMPLATE/--settings/scripts/script_inventory.json).
// Only "chat" scripts get a shell rule. "dev" and "lib" scripts get none, so they are refused.
const INVENTORY: &str = include_str!("../../kit/_TEMPLATE/--settings/scripts/script_inventory.json");

// (where the script lives, its file name, its class) for each entry of the inventory.
fn inventory() -> Vec<(String, String, String)> {
    let v: serde_json::Value = serde_json::from_str(INVENTORY).unwrap_or(serde_json::Value::Null);
    v["skrip"].as_array().map(|list| list.iter().filter_map(|e| Some((
        e["lokasi"].as_str()?.to_string(), e["nama"].as_str()?.to_string(), e["kelas"].as_str()?.to_string(),
    ))).collect()).unwrap_or_default()
}

// The chat scripts as paths relative to the user's folder, e.g. `--settings/scripts/check_links.py`. Anything that is not a plain relative path is dropped.
pub(crate) fn chat_scripts() -> Vec<String> {
    inventory().into_iter()
        .filter(|(_, _, kelas)| kelas == "chat")
        .map(|(lokasi, nama, _)| format!("{lokasi}/{nama}"))
        .filter(|p| !p.starts_with('/') && !p.contains("..") && !p.contains('\\') && !p.contains(':'))
        .collect()
}

// The chat scripts that really are in the user's folder: regular files (not links) whose real place is inside that folder.
// A link from the folder to a file elsewhere gets no rule, so a rule can never run a file outside the folder.
pub(crate) fn present_kit_scripts(root: &Path) -> Vec<String> {
    let Ok(real_root) = fs::canonicalize(root) else { return vec![] };
    chat_scripts().into_iter().filter(|rel| {
        let p = root.join(rel);
        fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_file())
            && fs::canonicalize(&p).is_ok_and(|real| real.starts_with(&real_root))
    }).collect()
}

// The exact command forms for one script path: python3 and python, bare and quoted, alone and with arguments after it.
fn push_forms(rules: &mut Vec<String>, path: &str) {
    for py in ["python3", "python"] {
        for q in ["", "\"", "'"] {
            let p = format!("{q}{path}{q}");
            rules.push(format!("Bash({py} {p})"));
            rules.push(format!("Bash({py} {p} *)"));
        }
    }
}

// Rules for the chat scripts in `present`, for the folder form `sp` (the form the agent is told, see script_dir_hint, e.g. `./Folder/--settings/scripts/`).
// A script outside --settings/scripts (build_tracker in 02_workflow/03_Tracker) keeps its own path, read from the same folder prefix.
// A folder name with spaces is written exactly, quoted as the agent quotes it. A name with brackets or quotes cannot be written into a
// rule (brackets end the rule, quotes change the command text), and a wildcard there matched deeper folders in the probe, so such a
// folder gets no script rules at all: the kit scripts do not run there until the folder is renamed.
pub(crate) fn script_rules(sp: &str, present: &[String]) -> Vec<String> {
    let well_formed = sp.starts_with("./") && sp.ends_with("/--settings/scripts/") && sp.len() <= 200 && !sp.contains("..");
    if !well_formed || sp.chars().any(|c| "`$;&|<>*\\\n\r\0()'\"".contains(c)) { return vec![]; }
    let folder = &sp[..sp.len() - "--settings/scripts/".len()];
    let chat = chat_scripts();
    let mut rules = vec![];
    for rel in present.iter().filter(|r| chat.contains(r)) { push_forms(&mut rules, &format!("{folder}{rel}")); }
    rules
}

// The same rules with the folder's full path, which the chat note gives the agent ("always use this full path"). Only for a path that
// no rule can hold badly (the same characters as script_rules refuses); a Windows path gets none, and the relative form is used there.
pub(crate) fn absolute_script_rules(root: &Path, present: &[String]) -> Vec<String> {
    let base = root.to_string_lossy().to_string();
    if !base.starts_with('/') || base.len() > 200 || base.contains("..") || base.chars().any(|c| "`$;&|<>*\\\n\r\0()'\"".contains(c)) { return vec![]; }
    let chat = chat_scripts();
    let mut rules = vec![];
    for rel in present.iter().filter(|r| chat.contains(r)) { push_forms(&mut rules, &format!("{base}/{rel}")); }
    rules
}

// The one thing that stays refused: commands that ask for the administrator password. Nothing in a job search needs them.
const DENIED: &[&str] = &["Bash(sudo *)"];

// Writes the agents may never make. A file the agents can write and a script can import or run is a way around the rules, so these are all refused:
// the kit's script folder and Claude's own folder (a written script could be run), every folder that holds a chat script (a planted module
// there is imported first, e.g. next to build_tracker), each chat script's file, and every CLAUDE.md (the app puts it into each later prompt).
// Deny rules win over the bare Write and Edit allow.
pub(crate) fn write_denials(present: &[String]) -> Vec<String> {
    let mut places: Vec<String> = vec!["**/--settings/**".into(), "**/.claude/**".into(), "**/CLAUDE.md".into()];
    for rel in present {
        places.push(format!("**/{rel}"));
        if let Some((dir, _)) = rel.rsplit_once('/') { places.push(format!("**/{dir}/**")); }
    }
    places.dedup();
    let mut seen = std::collections::HashSet::new();
    places.retain(|p| seen.insert(p.clone()));
    places.iter().flat_map(|p| [format!("Write({p})"), format!("Edit({p})")]).collect()
}

// What a folder name that cannot be written into a shell rule costs, in plain words (for the agent to tell the user). None when the name is fine.
pub(crate) fn folder_name_problem(root: &Path) -> Option<String> {
    let name = root.file_name()?.to_string_lossy().to_string();
    let bad: Vec<char> = "()'\"".chars().filter(|c| name.contains(*c)).collect();
    if bad.is_empty() { return None; }
    let list = bad.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(" ");
    Some(format!("Important: the user's folder name \"{name}\" has the character(s) {list}, so Vantage cannot allow the kit's scripts there (they are refused, nothing is run). Tell the user in plain words to rename the folder without those characters, then try again; do not try another way to run the scripts."))
}

// Private working files of ONE run (the permission rules, the agent, the note). They are files, never command-line text, for two reasons:
// the line would hit the system limit (Windows allows about 32,000 characters in all, 8,000 through a .cmd launcher; these alone were
// 20,000 to 40,000), and the note holds the user's own text, which must not show in the process list or in logs.
// Each run gets its own new folder in the user's temp folder: created fresh (it fails instead of reusing an existing name, so a planted
// folder or link is never followed), readable by the user only (0700 folder, 0600 files on Mac and Linux; the Windows temp folder is already
// per user), and removed again when this value is dropped: run finished, stopped by the user, or never started.
// If the folder cannot be made, the run does not start: there is no fallback that puts the text on the command line.
#[derive(Debug)]
pub(crate) struct RunFiles { dir: PathBuf }
const RUN_DIR_PREFIX: &str = "vantage-run-";
// A run lasts 45 minutes at most, so a folder this old belongs to a crashed app, not to a run.
const RUN_DIR_STALE: Duration = Duration::from_secs(12 * 3600);
pub(crate) const STORAGE_ERROR: &str = "Vantage could not create its private working files for this run (the temporary folder is full or not writable). Free some disk space or check the permissions of the temporary folder, then try again.";
static RUN_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl RunFiles {
    pub(crate) fn create_in(base: &Path) -> Result<RunFiles, String> {
        for _ in 0..16 {
            let n = RUN_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let dir = base.join(format!("{RUN_DIR_PREFIX}{}-{t:x}-{n}", std::process::id()));
            let mut b = fs::DirBuilder::new();
            #[cfg(unix)]
            { use std::os::unix::fs::DirBuilderExt; b.mode(0o700); }
            match b.create(&dir) {
                Ok(()) => return Ok(RunFiles { dir }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(STORAGE_ERROR.into()),
            }
        }
        Err(STORAGE_ERROR.into())
    }
    // Writes one file (a new file only) and returns its path. The content never leaves this file.
    pub(crate) fn write(&self, name: &str, content: &str) -> Result<PathBuf, String> {
        use std::io::Write;
        let path = self.dir.join(name);
        let mut o = fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        { use std::os::unix::fs::OpenOptionsExt; o.mode(0o600); }
        let mut f = o.open(&path).map_err(|_| STORAGE_ERROR.to_string())?;
        f.write_all(content.as_bytes()).map_err(|_| STORAGE_ERROR.to_string())?;
        f.flush().map_err(|_| STORAGE_ERROR.to_string())?;
        Ok(path)
    }
    // For `--print-cli-args` only: the probe tool runs the real CLI after this process ends, so the files must stay.
    pub(crate) fn keep(self) { std::mem::forget(self); }
}
impl Drop for RunFiles {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.dir); }
}
pub(crate) fn sweep_stale_run_files() { sweep_run_files(&std::env::temp_dir(), RUN_DIR_STALE); }
// At app start: removes the folders of runs that a crash left behind, and the shared folder of the older version (it held the notes by content).
pub(crate) fn sweep_run_files(base: &Path, max_age: Duration) {
    let _ = fs::remove_dir_all(base.join("vantage-cli"));
    let Ok(rd) = fs::read_dir(base) else { return };
    for e in rd.flatten() {
        if !e.file_name().to_string_lossy().starts_with(RUN_DIR_PREFIX) { continue; }
        let Ok(m) = fs::symlink_metadata(e.path()) else { continue };
        if !m.is_dir() { continue; }
        if m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age >= max_age) { let _ = fs::remove_dir_all(e.path()); }
    }
}

// Commands approved in a chat card pass only when they are exactly one of the kit's own script rules. Any other command is refused,
// so a card can never widen the shell rules (no free-form Bash, no node, sh -c, env, find -delete and so on).
pub(crate) fn approved_rules(extra: &[String], scripts: &[String]) -> Vec<String> {
    extra.iter().filter(|p| scripts.contains(p)).take(40).cloned().collect()
}

// The active profile, as the app itself knows it: the exact absolute path (never only the name, since two profiles can share one)
// and the chat's files relative to that path. The kit follows this path, so it must be the app's own path, not a guess.
pub(crate) fn folder_facts(root: &Path, thread: &str) -> String {
    let abs = root.to_string_lossy();
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    format!(
        "The user's personal Vantage folder is exactly `{abs}` (its name is \"{name}\"; always use this full path, because another profile can have the same name). \
This chat is saved day by day in `{CHAT_DIR}/{thread}/YYYY-MM-DD.jsonl` relative to that folder (full path `{abs}/{CHAT_DIR}/{thread}/YYYY-MM-DD.jsonl`); \
read older days there when the user refers to something you do not see."
    )
}
// Guidance in the prompt, not enforcement: the tool settings above and the app's own checks are what limit a session.
// Ordinary work in the user's folder needs no question; installs and system changes need a clear yes for that exact item.
pub(crate) const WORK_RULES: &str = "Work rules (guidance for you): ordinary work inside the user's Vantage folder, such as reading and writing files, running the kit's scripts and diagnosing a problem, needs no question. \
Installing a package or program, or changing this computer in any other way, needs the user's clear yes for that exact item in this chat; a general request, a system-check button or an earlier chat is not that yes. \
When the user asks you to fix something, diagnose first and report what is missing; install only after a separate clear yes. If the user declines an install, do not install it and say what it would take. \
Never use sudo. Ask before deleting something the user made.";
// What the shell can really do in a Vantage session, so the instructions say the same as the permission rules: only the kit's own chat scripts
// (the names in the kit's script inventory), run as `python3 <folder>/--settings/scripts/<name>.py`. Chat and scheduled runs use this one text.
pub(crate) fn shell_policy(sp: &str) -> String {
    let names: Vec<String> = chat_scripts().iter().filter_map(|r| r.strip_prefix("--settings/scripts/").map(|n| n.to_string())).collect();
    format!("Your shell is limited to the kit's own scripts: run one as `python3 {sp}<name>.py` (relative to your working folder), where <name> is one of: {}. \
Nothing else runs in the shell: no other python, no pip or installs, no chained commands, no sudo. For anything else use your file tools (Read, Write, Edit, Glob, Grep); \
when a step needs more than that, say so plainly and name what the user would have to do themselves.", names.join(", "))
}
// The one place that decides how Vantage starts Claude Code, for chat replies and for the scheduled Morning Report.
// Returns the command and the run's private files: keep the second value alive until the run has ended.
pub(crate) fn cli_command(bin: &Path, work: &Path, root: &Path, note: &str, model: &str, extra_allowed: &[String]) -> Result<(Command, RunFiles), String> {
    cli_command_in(&std::env::temp_dir(), bin, work, root, note, model, extra_allowed)
}
pub(crate) fn cli_command_in(base: &Path, bin: &Path, work: &Path, root: &Path, note: &str, model: &str, extra_allowed: &[String]) -> Result<(Command, RunFiles), String> {
    let files = RunFiles::create_in(base)?;
    let present = present_kit_scripts(root);
    let scripts: Vec<String> = script_rules(&script_dir_hint(work, root), &present).into_iter()
        .chain(absolute_script_rules(root, &present)).collect();
    // No settings source is loaded (see --setting-sources below), so the folder's CLAUDE.md is passed in here as instructions.
    let claude_md = fs::read_to_string(work.join("CLAUDE.md")).unwrap_or_default();
    let mut note = if claude_md.trim().is_empty() { note.to_string() } else { format!("{note}\n\n----- CLAUDE.md -----\n{claude_md}") };
    if let Some(problem) = folder_name_problem(root) { note = format!("{note}\n\n{problem}"); }
    // The permission rules go in one settings file (--settings), not on the command line: 276 rules were 17,000 to 31,000 characters.
    let allow: Vec<String> = ALLOWED.iter().map(|a| a.to_string()).chain(scripts.iter().cloned()).chain(approved_rules(extra_allowed, &scripts)).collect();
    let deny: Vec<String> = DENIED.iter().map(|d| d.to_string()).chain(write_denials(&present)).collect();
    let settings = serde_json::json!({ "permissions": { "allow": allow, "deny": deny } }).to_string();
    let mut cmd = claude_cmd(bin);
    cmd.current_dir(work)
        .args(["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
        // "default" (not acceptEdits): every tool outside the allow list is refused, with no prompt to answer.
        .args(["--permission-mode", "default", "--permission-prompts", "none"])
        // No MCP connectors from the user's own Claude setup (Gmail, Canva, …): Vantage does not use them, and their
        // tool lists alone add tens of thousands of tokens to every session.
        .arg("--strict-mcp-config")
        // Only the tools Vantage uses, and none of the user's own plugins and skills: together they halve what every
        // step of a reply has to carry (about 33k to 15k tokens measured).
        // One comma-separated value: several values after --tools stopped the launch in Claude Code 2.1.333 and later.
        .arg("--tools").arg(TOOLS.join(","))
        // No settings source at all. The folder's project settings were a trust gap: a `.claude/settings.json` there ran a
        // SessionStart hook (probed), and a `settings.local.json` granted Bash. The agent comes in through --agents (agent_args),
        // CLAUDE.md through the note and the rules through --settings, so nothing from the folder's settings is loaded.
        .args(["--setting-sources", ""])
        .args(["--model", model]);
    cmd.arg("--settings").arg(files.write("settings.json", &settings)?);
    cmd.arg("--append-system-prompt-file").arg(files.write("note.txt", &note)?);
    Ok((cmd, files))
}

// The agent (Raka, Sinta, …) for this run, as `--agents <file> --agent <name>`: its file from the work folder's .claude/agents, read here
// and passed as a run file, because Claude Code would otherwise load the folder's settings and hooks to find it. Empty when the agent is not
// there or its name is not a plain word (then the run has no agent, and the caller says so).
pub(crate) fn agent_args(files: &RunFiles, work: &Path, name: &str) -> Result<Vec<String>, String> {
    let plain = !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !plain { return Ok(vec![]); }
    let Ok(text) = fs::read_to_string(work.join(".claude").join("agents").join(format!("{name}.md"))) else { return Ok(vec![]) };
    let Some(def) = parse_agent(&text) else { return Ok(vec![]) };
    let json = serde_json::json!({ name: def }).to_string();
    let file = files.write("agent.json", &json)?;
    Ok(vec!["--agents".into(), file.to_string_lossy().to_string(), "--agent".into(), name.into()])
}

// An agent file: `---` frontmatter with `description:` and `tools:` lines, then the prompt. None when there is no prompt.
pub(crate) fn parse_agent(text: &str) -> Option<serde_json::Value> {
    let rest = text.trim_start().strip_prefix("---")?;
    let (front, body) = rest.split_once("\n---")?;
    let mut desc = String::new();
    let mut tools: Vec<String> = vec![];
    for line in front.lines() {
        if let Some(v) = line.strip_prefix("description:") { desc = v.trim().trim_matches('"').to_string(); }
        if let Some(v) = line.strip_prefix("tools:") {
            tools = v.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        }
    }
    let prompt = body.trim();
    if prompt.is_empty() { return None; }
    let mut def = serde_json::json!({ "description": desc, "prompt": prompt });
    // No tools line means the agent gets the run's own tools, so an empty list is left out (it would mean none).
    if !tools.is_empty() { def["tools"] = serde_json::json!(tools); }
    Some(def)
}

// `vantage-app --print-cli-args`: the exact arguments the app gives Claude Code, as JSON. tools/permission_probe.py runs the real CLI with them,
// so the permission check never drifts from what the app really does.
pub fn print_cli_args(work: &str, root: &str, agent: &str) {
    let note = format!("The kit scripts are in `{}`.", script_dir_hint(Path::new(work), Path::new(root)));
    let Ok((mut c, files)) = cli_command(Path::new("claude"), Path::new(work), Path::new(root), &note, "haiku", &[]) else { println!("[]"); return };
    if !agent.is_empty() { match agent_args(&files, Path::new(work), agent) { Ok(a) => { c.args(a); } Err(_) => { println!("[]"); return; } } }
    files.keep();
    let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().to_string()).collect();
    println!("{}", serde_json::to_string(&args).unwrap_or_default());
}

// One reply in one chat. `agent` runs the session as that Vantage agent (Raka, Laras); empty = Nova. `context` comes
// from the page: the chat's own rules and, for the first message of a fresh session, the end of the earlier conversation.
const TOOLS: &[&str] = &["Read", "Write", "Edit", "Glob", "Grep", "Task", "Bash", "WebSearch", "WebFetch", "TodoWrite"];

#[tauri::command]
#[allow(clippy::too_many_arguments)] // the page passes each setting separately
pub fn nova_send(app: AppHandle, root: String, thread: String, session: String, context: String, text: String, agent: String, model: String, preload: bool, effort: String, budget: f64, extra_allowed: Vec<String>) -> Result<(), String> {
    let bin = find_claude().ok_or("Claude Code is not installed yet.")?;
    if !chat_ok(&thread) || !(agent.is_empty() || chat_ok(&agent)) || !chat_ok(&model) { return Err("Unknown chat.".into()); }
    let root = PathBuf::from(root);
    if !root.is_dir() { return Err("The Vantage folder was not found.".into()); }
    let mut guard = RUNS.lock().unwrap();
    let runs = guard.get_or_insert_with(HashMap::new);
    if runs.contains_key(&thread) { return Err("Still answering in this chat.".into()); }
    let facts = folder_facts(&root, &thread);
    let sp = script_dir_hint(&work_dir(&root), &root);
    let policy = shell_policy(&sp);
    let mut note = format!(
        "You are talking to the user in a chat inside the Vantage desktop app (not claude.ai). The app has four chats in a corner dock, like a messenger, plus the user's own chats with Nova: \
Nova (manager / assistant), Raka (profile), the Lamaran group (job search and applications) and Laras (interview practice). {facts} \
Keep status.md up to date as the SOPs say, because later sessions rely on it. Keep chat \
replies short (two or three sentences, six at most when it matters): results are files, so name the file instead of repeating its content. {policy} Use a kit script when one fits. You may read files anywhere on this computer when the user points to them. Do the work instead of explaining why it cannot be done. \
{WORK_RULES} The user's facts live in ONE file, 01_user_documents/raw_facts_about_you.md: \
when asked to check or change raw facts, open and edit that file, not the about-item files or the project folders in materials/."
    );
    if !context.trim().is_empty() {
        note.push_str("\n\n");
        note.push_str(&context);
    }
    // A fresh session gets the files every conversation starts with already in its instructions, so it does not
    // spend a round trip (which re-sends the whole conversation) reading them. The opening flow is for claude.ai only.
    if preload {
        note.push_str("\n\nThe two files every conversation starts with are below; do not read them again in this session unless they may have changed.");
        for (label, p) in [("status.md", root.join("01_user_documents/--usersettings/status.md")), ("the user's CLAUDE.md", root.join("CLAUDE.md"))] {
            if let Ok(t) = std::fs::read_to_string(&p) {
                note.push_str(&format!("\n\n----- {label} ({}) -----\n{t}", p.display()));
            }
        }
    }
    // Files that are only an iCloud placeholder make the agent's first Read time out: fetch them first (bounded, so a chat never hangs).
    keep_core_files_local(&root, std::time::Duration::from_secs(8));
    let work = work_dir(&root);
    crate::ensure_agents(&work, &root);
    version_gate(&bin)?;
    let (mut cmd, files) = cli_command(&bin, &work, &root, &note, &model, &extra_allowed)?;
    if !agent.is_empty() {
        cmd.args(agent_args(&files, &work, &agent)?);
    }
    // How hard the model thinks (thinking is billed as output): low for plain conversation, default for real work.
    if chat_ok(&effort) {
        cmd.args(["--effort", &effort]);
    }
    // Emergency brake: a reply that would cost more than this stops instead of draining the user's plan.
    if budget > 0.0 {
        cmd.args(["--max-budget-usd", &format!("{budget:.2}")]);
    }
    if !session.is_empty() {
        cmd.args(["--resume", &session]);
    }
    // The message goes in on stdin, so nothing the user types can be read as a command-line option.
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| start_error(&e))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        if let Err(e) = stdin.write_all(text.as_bytes()) { let _ = child.kill(); let _ = child.wait(); return Err(e.to_string()); }
    }
    let (Some(out), Some(mut err)) = (child.stdout.take(), child.stderr.take()) else { let _ = child.kill(); let _ = child.wait(); return Err("No output from Claude Code.".into()) };
    runs.insert(thread.clone(), child);
    std::thread::spawn(move || {
        let _files = files;   // the run's private files go when this thread ends: after a normal end and after a stop alike
        let errs = std::thread::spawn(move || { let mut s = String::new(); let _ = err.read_to_string(&mut s); s });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(ev) = serde_json::from_str::<serde_json::Value>(&line) {
                let _ = app.emit_to("main", "nova-event", serde_json::json!({"thread": thread, "ev": ev}));
            }
        }
        let child = RUNS.lock().unwrap().as_mut().and_then(|m| m.remove(&thread));
        let code = child.and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
        let stderr = errs.join().unwrap_or_default();
        let _ = app.emit_to("main", "nova-done", serde_json::json!({"thread": thread, "code": code, "stderr": stderr.trim()}));
    });
    Ok(())
}

// The files every agent session reads first. With iCloud Drive "Optimise Mac Storage" a file can be only a placeholder (macOS "dataless"); reading it blocks
// until it is fetched and the agent's Read tool then fails with "read time out" (the agent then guesses, or says it cannot open its own SOP).
// The app already handled this for the Inbox; the agents' own files had no such care.
pub(crate) fn core_files(root: &Path) -> Vec<PathBuf> {
    let work = work_dir(root);
    let mut v = vec![work.join("CLAUDE.md"), root.join("CLAUDE.md"), root.join("01_user_documents/raw_facts_about_you.md")];
    for dir in [root.join("--settings/sop"), root.join("--settings/docs"), root.join("01_user_documents/--usersettings"), root.join("--settings/agents"), work.join(".claude/agents")] {
        if let Ok(rd) = std::fs::read_dir(&dir) { v.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_file())); }
    }
    v.sort(); v.dedup(); v.retain(|p| p.is_file()); v.truncate(400); v
}
#[cfg(target_os = "macos")]
fn is_dataless(p: &Path) -> bool {
    use std::os::macos::fs::MetadataExt;
    std::fs::metadata(p).map(|m| m.st_flags() & 0x4000_0000 != 0).unwrap_or(false)
}
#[cfg(not(target_os = "macos"))]
fn is_dataless(_p: &Path) -> bool { false }
/// Asks iCloud to download the core files that are not on this Mac yet and waits (at most `wait`). Returns how many are still not local.
pub(crate) fn keep_core_files_local(root: &Path, wait: std::time::Duration) -> usize {
    let mut pending: Vec<PathBuf> = core_files(root).into_iter().filter(|p| is_dataless(p)).collect();
    if pending.is_empty() { return 0; }
    #[cfg(target_os = "macos")]
    for p in &pending { let _ = Command::new("/usr/bin/brctl").arg("download").arg(p).stdout(Stdio::null()).stderr(Stdio::null()).spawn(); }
    let start = std::time::Instant::now();
    while !pending.is_empty() && start.elapsed() < wait {
        std::thread::sleep(std::time::Duration::from_millis(250));
        pending.retain(|p| is_dataless(p));
    }
    pending.len()
}

// Whether a reply is still running in this chat (the page asks when its own record of it was lost).
#[tauri::command]
pub fn nova_busy(thread: String) -> bool {
    RUNS.lock().unwrap().as_ref().map(|m| m.contains_key(&thread)).unwrap_or(false)
}

#[tauri::command]
pub fn nova_stop(thread: String) -> Result<(), String> {
    if let Some(c) = RUNS.lock().unwrap().as_mut().and_then(|m| m.get_mut(&thread)) {
        c.kill().map_err(|e| e.to_string())?;
    }
    Ok(())
}

// Chat ids, agent names and model aliases: short lowercase words only (they end up in paths and arguments).
fn chat_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

// What a finished Claude Code run says at its end (its last "result" line): the error text, and the tools it was NOT allowed to use.
// Only tool NAMES are kept. The command, the path and the tool input are never read, so this summary is safe to show and to store.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct StreamEnd { pub error: String, pub denied: Vec<String> }

pub(crate) fn read_stream_end(lines: impl BufRead) -> StreamEnd {
    let mut end = StreamEnd::default();
    for line in lines.lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        if v["type"] != "result" { continue; }
        if v["is_error"] == true { end.error = v["result"].as_str().unwrap_or("").to_string(); }
        for d in v["permission_denials"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(name) = d["tool_name"].as_str().and_then(safe_tool_name) {
                if !end.denied.contains(&name) { end.denied.push(name); }
            }
        }
    }
    end
}

// A tool name as Claude Code writes it ("Bash", "WebFetch", "mcp__server__tool"). Anything else is dropped.
pub(crate) fn safe_tool_name(n: &str) -> Option<String> {
    let ok = !n.is_empty() && n.len() <= 60 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    ok.then(|| n.to_string())
}

// Tauri command: run one of the kit's own scripts (by name, from <user>/--settings/scripts) and return its stdout.
// Only plain file names are accepted, so the page cannot run anything else. Add to nova.rs and to generate_handler!.
#[tauri::command]
pub async fn run_kit_script(root: String, script: String, args: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || run_script(&root, &script, &args)).await.map_err(|e| e.to_string())?
}

// Runs one kit script with the user's folder as its working directory (so a path like 01_user_documents/... means the same to the script as to the page).
fn run_script(root: &str, script: &str, args: &[String]) -> Result<String, String> {
    if script.is_empty() || !script.ends_with(".py") || script.contains('/') || script.contains('\\') || script.contains("..") {
        return Err("Unknown script.".to_string());
    }
    let path = PathBuf::from(root).join("--settings").join("scripts").join(script);
    if !path.is_file() { return Err("This script is not part of your Vantage files yet. Update Vantage first.".to_string()); }
    let py = crate::pyfind::for_kit_scripts()?;
    let mut c = std::process::Command::new(py);
    crate::quiet(&mut c);
    let out = c.current_dir(root).arg(&path).args(args.iter().take(4)).arg(root).output().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "Python is not installed or not found. Open Settings > System check to fix it.".to_string() } else { e.to_string() })?;
    if !out.status.success() && out.stdout.is_empty() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().chars().take(400).collect::<String>();
        return Err(if msg.is_empty() { "The script stopped without a message.".to_string() } else { msg });
    }
    if out.stdout.len() > 200_000 { return Err("Too much output.".to_string()); }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

// Writes an exported chat to the file the user chose in the system "Save as" window (JSON only, bounded size).
#[tauri::command]
pub fn save_text(path: String, text: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("json")) != Some(true) { return Err("Only .json files can be saved here.".into()); }
    if text.len() > 50_000_000 { return Err("The file is too large.".into()); }
    std::fs::write(&p, text).map_err(|e| e.to_string())
}

// The chat log: one JSON line per message, one file per day, one folder per chat.
fn day_ok(day: &str) -> bool {
    day.len() == 10 && day.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() })
}

#[tauri::command]
pub fn nova_chat_append(root: String, chat: String, day: String, msg: serde_json::Value) -> Result<(), String> {
    use std::io::Write;
    if !day_ok(&day) || !chat_ok(&chat) { return Err("Bad day.".into()); }
    let dir = PathBuf::from(root).join(CHAT_DIR).join(chat);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{day}.jsonl"))).map_err(|e| e.to_string())?;
    writeln!(f, "{}", serde_json::to_string(&msg).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

// The last `limit` messages, oldest first, from the newest day files.
#[tauri::command]
pub fn nova_chat_load(root: String, chat: String, limit: usize) -> Vec<serde_json::Value> {
    if !chat_ok(&chat) { return Vec::new(); }
    let dir = PathBuf::from(root).join(CHAT_DIR).join(chat);
    let mut days: Vec<PathBuf> = std::fs::read_dir(&dir).map(|rd| rd.flatten().map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "jsonl").unwrap_or(false) && p.file_stem().map(|s| day_ok(&s.to_string_lossy())).unwrap_or(false)).collect())
        .unwrap_or_default();
    days.sort();
    let mut out: Vec<serde_json::Value> = Vec::new();
    for p in days.iter().rev() {
        let mut msgs: Vec<serde_json::Value> = std::fs::read_to_string(p).unwrap_or_default().lines()
            .filter_map(|l| serde_json::from_str(l).ok()).collect();
        msgs.append(&mut out);
        out = msgs;
        if out.len() >= limit { break; }
    }
    let n = out.len().saturating_sub(limit);
    out.split_off(n)
}

// Small talk ("oke", "bentar gua kirim") gets a short Haiku answer instead of waking a full working session.
// Haiku also decides: it answers exactly WORK when the message needs real work, and the page then starts the
// working session. No tools, no folder access, nothing saved by Claude Code; runs in an empty folder.
#[tauri::command]
pub async fn nova_quick(prompt: String, system: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bin = find_claude().ok_or("Claude Code is not installed yet.")?;
        let dir = std::env::temp_dir().join("vantage-quick");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut child = claude_cmd(&bin).current_dir(&dir)
            .args(["-p", "--model", "haiku", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--tools", "", "--strict-mcp-config", "--max-budget-usd", "0.05", "--system-prompt", &system])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().map_err(|e| e.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin.write_all(prompt.as_bytes()).map_err(|e| e.to_string())?;
        }
        let o = child.wait_with_output().map_err(|e| e.to_string())?;
        // The result line, plus the plan usage (5-hour and weekly limits) Claude Code reports along the way.
        let mut v = serde_json::Value::Null;
        let mut limits = serde_json::Value::Null;
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            match ev["type"].as_str() {
                Some("result") => v = ev,
                Some("rate_limit_event") => limits = ev["rate_limit_info"].clone(),
                _ => {}
            }
        }
        if v.is_null() { return Err(String::from_utf8_lossy(&o.stderr).trim().to_string()); }
        if v["is_error"].as_bool().unwrap_or(false) { return Err(v["result"].as_str().unwrap_or("error").to_string()); }
        v["rate_limit_info"] = limits;
        // The whole result: the answer plus usage and cost, which the page shows under the reply.
        Ok(v)
    }).await.map_err(|e| e.to_string())?
}

// Tidying the Inbox: Raka decides where each file goes and writes the plan; the app checks and carries it out, so
// Claude never moves files itself. Plan: {"items": [{"from": "<path inside the Inbox>", "to": "01_user_documents/…",
// "action": "move" | "trash"}]}. Destinations must stay inside 01_user_documents and never replace an existing file.
pub const INBOX_PLAN: &str = "01_user_documents/--usersettings/inbox_plan.json";

// What a tidy-up did. `duplicates` are Inbox files whose content was already at the destination (they went to the Trash).
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Tidy { moved: Vec<(String, String)>, trashed: Vec<String>, skipped: Vec<(String, String)>, #[serde(default)] duplicates: Vec<(String, String)> }
#[derive(Serialize, Default)]
pub struct Undo { restored: Vec<(String, String)>, skipped: Vec<(String, String)> }
const INBOX_LAST: &str = "01_user_documents/--usersettings/inbox_last.json";

// Where a tidy-up may put things (never anywhere else, never over an existing file): the materials, the Master CV, the reference
// CVs, the experience notes, the study plans, the two main text files, and loose morning reports.
const TIDY_DIRS: &[&str] = &["01_user_documents/materials", "01_user_documents/Master_CV", "01_user_documents/00_other_cv_as_role_model",
    "01_user_documents/your_recalling_journey", "01_user_documents/recommended_skill_for_you", "02_workflow/Laporan_Pagi"];
const TIDY_FILES: &[&str] = &["01_user_documents/raw_facts_about_you.md", "01_user_documents/interview_stories.md"];
fn tidy_target_ok(root: &Path, dst: &Path) -> bool {
    let Ok(rel) = dst.strip_prefix(root) else { return false };
    let r = rel.to_string_lossy().replace('\\', "/");
    TIDY_FILES.contains(&r.as_str()) || TIDY_DIRS.iter().any(|d| r == *d || r.starts_with(&format!("{d}/")))
}
// Plain words for the errors people meet on Windows (5 = access denied, 32/33 = file in use) and elsewhere.
fn friendly_io(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(5) | Some(32) | Some(33) | Some(13) => "another program is using it (Explorer, Word, a PDF reader...): close it and press Tidy up again".into(),
        Some(3) | Some(2) => "it was moved or renamed while the tidy-up ran".into(),
        _ => e.to_string(),
    }
}
// A name for something that would land on an existing one: "report.pdf" -> "report_from_inbox.pdf" (-> "_from_inbox_2" ...). Nothing is overwritten.
fn kept_both_name(dst: &Path) -> PathBuf {
    let dir = dst.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = dst.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let (stem, ext) = match (dst.is_dir(), name.rfind('.')) { (false, Some(i)) if i > 0 => (name[..i].to_string(), name[i..].to_string()), _ => (name.clone(), String::new()) };
    let mut n = 1;
    loop {
        let cand = dir.join(if n == 1 { format!("{stem}_from_inbox{ext}") } else { format!("{stem}_from_inbox_{n}{ext}") });
        if !cand.exists() { return cand; }
        n += 1;
    }
}
fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? { let e = e?; copy_tree(&e.path(), &dst.join(e.file_name()))?; }
        Ok(())
    } else { std::fs::copy(src, dst).map(|_| ()) }
}
// Rename; when that is refused (another drive, a locked file) copy and then remove the original. If part of the original cannot be
// removed the copy stays and the user is told, so nothing is ever lost and nothing is half moved without a word.
fn move_path(src: &Path, dst: &Path) -> Result<Option<String>, String> {
    if std::fs::rename(src, dst).is_ok() { return Ok(None); }
    copy_tree(src, dst).map_err(|e| { let _ = if dst.is_dir() { std::fs::remove_dir_all(dst) } else { std::fs::remove_file(dst) }; friendly_io(&e) })?;
    let gone = if src.is_dir() { std::fs::remove_dir_all(src) } else { std::fs::remove_file(src) };
    match gone { Ok(()) => Ok(None), Err(e) => Ok(Some(format!("copied, but the original is still in the Inbox ({}): delete it by hand", friendly_io(&e)))) }
}

// Two files with exactly the same bytes (sizes first, then the content in chunks).
fn same_file(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if !ma.is_file() || !mb.is_file() || ma.len() != mb.len() { return false; }
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut ba, mut bb) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let (Ok(na), Ok(nb)) = (fa.read(&mut ba), fb.read(&mut bb)) else { return false };
        if na != nb || ba[..na] != bb[..nb] { return false; }
        if na == 0 { return true; }
    }
}

pub fn apply_plan(root: &Path, plan: &serde_json::Value) -> Tidy { apply_plan_with(root, plan, &crate::to_trash) }

pub fn apply_plan_with(root: &Path, plan: &serde_json::Value, trash: &dyn Fn(&Path) -> Result<(), String>) -> Tidy {
    let inbox = root.join(crate::INBOX);
    let clean = |rel: &str| !rel.is_empty() && !Path::new(rel).is_absolute() && !rel.split(['/', '\\']).any(|c| c == "..");
    let mut out = Tidy::default();
    for it in plan["items"].as_array().cloned().unwrap_or_default() {
        let from = it["from"].as_str().unwrap_or("").trim().trim_start_matches(&format!("{}/", crate::INBOX)).to_string();
        let to = it["to"].as_str().unwrap_or("").trim().replace('\\', "/");
        let src = inbox.join(&from);
        if !clean(&from) || !src.exists() { out.skipped.push((from, "not in the Inbox".into())); continue; }
        if it["action"].as_str() == Some("trash") {
            match trash(&src) { Ok(()) => out.trashed.push(from), Err(e) => out.skipped.push((from, e)) }
            continue;
        }
        let mut dst = root.join(&to);
        if !clean(&to) || !tidy_target_ok(root, &dst) { out.skipped.push((from, "that place is not one a tidy-up may use (materials, Master CV, reference CVs, notes, plans, raw facts)".into())); continue; }
        let mut to = to;
        if dst.exists() && same_file(&src, &dst) {
            // The very same file is already in place: there is no second copy to keep. The Inbox copy goes to the Trash.
            match trash(&src) { Ok(()) => out.duplicates.push((from, to)), Err(e) => out.skipped.push((from, e)) }
            continue;
        }
        if dst.exists() {
            // Already there (typically an older copy of raw facts or a CV): keep both, the user or Raka compares them afterwards.
            dst = kept_both_name(&dst);
            to = dst.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or(to);
        }
        if let Some(d) = dst.parent() { let _ = std::fs::create_dir_all(d); }
        match move_path(&src, &dst) {
            Ok(None) => out.moved.push((from, to)),
            Ok(Some(note)) => out.skipped.push((from, note)),
            Err(e) => out.skipped.push((from, e)),
        }
    }
    out
}

// The last tidy-up is kept so it can be undone from the Inbox page (moves only: the Trash has its own way back).
fn save_last(root: &Path, t: &Tidy) {
    if t.moved.is_empty() && t.trashed.is_empty() && t.duplicates.is_empty() { return; }
    if let Ok(j) = serde_json::to_string_pretty(t) { let _ = std::fs::create_dir_all(root.join(INBOX_LAST).parent().unwrap()); let _ = std::fs::write(root.join(INBOX_LAST), j); }
}
fn load_last(root: &Path) -> Option<Tidy> {
    serde_json::from_str(&std::fs::read_to_string(root.join(INBOX_LAST)).ok()?).ok()
}
// Puts every moved item back into the Inbox. Never overwrites: a taken name gets "_restored". Done once.
fn undo_last(root: &Path) -> Undo {
    let mut u = Undo::default();
    let Some(t) = load_last(root) else { return u };
    let inbox = root.join(crate::INBOX);
    let clean = |rel: &str| !rel.is_empty() && !Path::new(rel).is_absolute() && !rel.split(['/', '\\']).any(|c| c == "..");
    for (from, to) in t.moved {
        let placed = root.join(&to);
        if !clean(&from) || !clean(&to) || !tidy_target_ok(root, &placed) { u.skipped.push((to, "not a place Vantage moved it to".into())); continue; }
        if !placed.exists() { u.skipped.push((to, "it is no longer there".into())); continue; }
        let mut back = inbox.join(&from);
        if back.exists() {
            let name = back.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let (stem, ext) = match (placed.is_dir(), name.rfind('.')) { (false, Some(i)) if i > 0 => (name[..i].to_string(), name[i..].to_string()), _ => (name.clone(), String::new()) };
            let mut n = 1;
            loop { let c = back.with_file_name(if n == 1 { format!("{stem}_restored{ext}") } else { format!("{stem}_restored_{n}{ext}") }); if !c.exists() { back = c; break; } n += 1; }
        }
        if let Some(d) = back.parent() { let _ = std::fs::create_dir_all(d); }
        match move_path(&placed, &back) {
            Ok(_) => u.restored.push((to, back.strip_prefix(&inbox).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or(from))),
            Err(e) => u.skipped.push((to, e)),
        }
    }
    let _ = std::fs::remove_file(root.join(INBOX_LAST));
    u
}

#[tauri::command]
pub async fn nova_inbox_last(root: String) -> Option<Tidy> { load_last(Path::new(&root)) }

#[tauri::command]
pub async fn nova_inbox_undo(root: String) -> Result<Undo, String> {
    tauri::async_runtime::spawn_blocking(move || undo_last(Path::new(&root))).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn nova_inbox_apply(root: String) -> Result<Tidy, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = PathBuf::from(root);
        let plan_path = root.join(INBOX_PLAN);
        let plan: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&plan_path).map_err(|_| "Raka did not write a plan.".to_string())?)
            .map_err(|e| format!("The plan could not be read: {e}"))?;
        let out = apply_plan(&root, &plan);
        save_last(&root, &out);
        // Done once: keep the plan as a record, but never carry it out twice.
        let _ = std::fs::rename(&plan_path, plan_path.with_extension("applied.json"));
        Ok(out)
    }).await.map_err(|e| e.to_string())?
}

// Fixture tests: fake `claude` scripts in a temp folder (no real Claude account, no user data), and the real stream parser.
#[cfg(test)]
mod status_tests {
    use super::*;
    use std::{fs, io::Cursor};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vantage_cli_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    #[cfg(unix)]
    fn script(name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir(name).join("claude");
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
    #[cfg(unix)]
    const READY: &str = "case \"$1\" in --version) echo '2.1.314 (Claude Code)';; auth) echo '{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"subscriptionType\":\"pro\"}';; esac";

    #[test]
    #[cfg(unix)]
    fn a_status_probe_times_out_even_when_a_descendant_holds_stdout_open() {
        let p = script("inherited_stdout", "sleep 2 & echo ready");
        let start = std::time::Instant::now();
        assert_eq!(bounded(&mut Command::new(p), Duration::from_millis(200)), Probe::Timeout);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn versions_are_read_from_the_cli_answer() {
        assert_eq!(parse_version("2.1.314 (Claude Code)"), Some((2, 1, 314)));
        assert_eq!(parse_version("2.1.281\n"), Some((2, 1, 281)));
        assert_eq!(parse_version("2.1.300-beta.1 (Claude Code)"), Some((2, 1, 300)));
        assert_eq!(parse_version("oops"), None);
        assert_eq!(parse_version(""), None);
        assert!(parse_version("2.1.280").unwrap() < MIN_CLAUDE && parse_version("2.1.281").unwrap() >= MIN_CLAUDE && parse_version("3.0.0").unwrap() >= MIN_CLAUDE);
        assert!(parse_version("2.2.0").unwrap() >= MIN_CLAUDE && parse_version("2.0.999").unwrap() < MIN_CLAUDE);
    }

    #[cfg(unix)]
    #[test]
    fn an_old_claude_says_update_required_before_the_sign_in_check() {
        // The sign-in answer would be "signed in": the state must still be update_required, and no sign-in is asked for.
        let body = "case \"$1\" in --version) echo '2.1.280 (Claude Code)';; auth) echo '{\"loggedIn\":true}';; esac";
        let s = connection(Some(&script("old", body)), CHECK_LIMIT);
        assert_eq!((s.state.as_str(), s.installed, s.logged_in), ("update_required", true, false));
        assert!(s.detail.contains("must be updated") && s.detail.contains("2.1.281") && s.detail.contains("2.1.280"), "{}", s.detail);
        let at_min = "case \"$1\" in --version) echo '2.1.281 (Claude Code)';; auth) echo '{\"loggedIn\":true}';; esac";
        assert_eq!(connection(Some(&script("atmin", at_min)), CHECK_LIMIT).state, "ready");
        // A version that cannot be read is not proof of an old one: the normal checks go on.
        let odd = "case \"$1\" in --version) echo 'dev build';; auth) echo '{\"loggedIn\":true}';; esac";
        assert_eq!(connection(Some(&script("odd", odd)), CHECK_LIMIT).state, "ready");
    }

    #[cfg(unix)]
    #[test]
    fn a_named_chat_or_sinta_is_stopped_by_the_gate_for_an_old_claude_only() {
        let old = script("gate_old", "case \"$1\" in --version) echo '2.1.200 (Claude Code)';; esac");
        let err = version_gate(&old).unwrap_err();
        assert!(err.starts_with("Claude Code must be updated"), "{err}");
        assert!(version_gate(&script("gate_new", READY)).is_ok());
        // A check that fails to run is left to the run itself.
        assert!(version_gate(&script("gate_fail", "exit 3")).is_ok());
    }

    #[test]
    fn no_file_means_missing() {
        let s = connection(None, CHECK_LIMIT);
        assert_eq!((s.state.as_str(), s.installed, s.logged_in), ("missing", false, false));
    }

    #[cfg(unix)]
    #[test]
    fn a_signed_in_claude_is_ready_and_reports_its_version() {
        let s = connection(Some(&script("ready", READY)), CHECK_LIMIT);
        assert_eq!((s.state.as_str(), s.installed, s.logged_in, s.version.as_str(), s.method.as_str()), ("ready", true, true, "2.1.314 (Claude Code)", "claude.ai"));
        assert!(s.detail.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_that_is_not_signed_in_says_so() {
        let body = "case \"$1\" in --version) echo 2.1.314;; auth) echo '{\"loggedIn\":false}'; exit 1;; esac";
        let s = connection(Some(&script("loggedout", body)), CHECK_LIMIT);
        assert_eq!((s.state.as_str(), s.installed, s.logged_in), ("not_logged_in", true, false));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_this_computer_will_not_run_is_blocked_not_missing() {
        use std::os::unix::fs::PermissionsExt;
        let p = script("blocked", READY);
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        let s = connection(Some(&p), CHECK_LIMIT);
        assert_eq!((s.state.as_str(), s.installed, s.logged_in), ("blocked", true, false), "{s:?}");
        assert!(s.detail.contains("does not allow") || s.detail.contains("could not be started"), "{}", s.detail);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_answer_is_a_failed_check_not_a_sign_out() {
        let body = "case \"$1\" in --version) echo 2.1.314;; auth) echo 'oops, not json';; esac";
        let s = connection(Some(&script("garbage", body)), CHECK_LIMIT);
        assert_eq!((s.state.as_str(), s.logged_in), ("check_failed", false));
    }

    #[cfg(unix)]
    #[test]
    fn a_check_that_hangs_is_stopped_and_reported_as_failed() {
        let body = "case \"$1\" in --version) echo 2.1.314;; auth) exec sleep 30;; esac";
        let t0 = std::time::Instant::now();
        let s = connection(Some(&script("hang", body)), Duration::from_secs(1));
        assert_eq!(s.state, "check_failed", "{s:?}");
        assert!(t0.elapsed() < Duration::from_secs(10), "the check must stop at its limit");
    }

    #[test]
    fn the_prompt_names_the_exact_active_folder_and_relative_chat_path() {
        // Two profiles called "Helmi" in different places: each prompt carries its own full path, never only the name.
        let a = folder_facts(Path::new("/Users/a/Documents/Vantage/Helmi"), "raka");
        let b = folder_facts(Path::new("/Users/a/Desktop/Helmi"), "raka");
        assert!(a.contains("exactly `/Users/a/Documents/Vantage/Helmi`") && b.contains("exactly `/Users/a/Desktop/Helmi`"), "{a} / {b}");
        assert!(a.contains("`01_user_documents/--usersettings/nova_chat/raka/YYYY-MM-DD.jsonl` relative to that folder"), "{a}");
        assert!(a.contains("(full path `/Users/a/Documents/Vantage/Helmi/01_user_documents/--usersettings/nova_chat/raka/YYYY-MM-DD.jsonl`)"), "{a}");
        assert!(!a.contains("{") && !a.contains("\"Helmi/"), "no bare name-prefixed path: {a}");
    }
    #[test]
    fn a_denied_tool_is_remembered_by_name_only() {
        let stream = r#"{"type":"assistant","message":{"content":[]}}
{"type":"result","subtype":"success","is_error":false,"result":"done","permission_denials":[{"tool_name":"WebFetch","tool_use_id":"t1","tool_input":{"url":"https://example.invalid/secret?token=abc"}},{"tool_name":"Bash","tool_use_id":"t2","tool_input":{"command":"rm -rf /Users/x/secret"}},{"tool_name":"Bash","tool_use_id":"t3","tool_input":{"command":"ls"}},{"tool_name":"Bad Name;rm","tool_input":{}}]}"#;
        let end = read_stream_end(Cursor::new(stream));
        assert_eq!(end.denied, vec!["WebFetch".to_string(), "Bash".to_string()], "names once each, unsafe names dropped");
        assert!(end.error.is_empty(), "a finished report is not an error");
        let all = format!("{end:?}");
        assert!(!all.contains("secret") && !all.contains("token") && !all.contains("rm -rf"), "no command, path or input may leak: {all}");
    }

    #[test]
    fn a_failed_run_keeps_its_error_text_and_its_denials() {
        let stream = r#"{"type":"result","is_error":true,"result":"Reached the maximum budget","permission_denials":[{"tool_name":"Bash"}]}"#;
        let end = read_stream_end(Cursor::new(stream));
        assert_eq!(end.error, "Reached the maximum budget");
        assert_eq!(end.denied, vec!["Bash".to_string()]);
    }
    #[test]
    fn a_report_that_still_succeeds_keeps_no_error_when_an_optional_action_was_refused() {
        // Fixture stream: the optional web fetch was refused, but the run finished normally (no is_error).
        let stream = concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"WebFetch","input":{"url":"https://example.invalid/x?token=secret"}}]}}"#, "\n",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Report written.","permission_denials":[{"tool_name":"WebFetch","tool_use_id":"t1","tool_input":{"url":"https://example.invalid/x?token=secret"}}]}"#, "\n"
        );
        let end = read_stream_end(Cursor::new(stream));
        assert!(end.error.is_empty(), "{}", end.error);
        assert_eq!(end.denied, vec!["WebFetch".to_string()]);
        assert!(!end.denied.join(" ").contains("secret"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vantage_test_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn user_folder(name: &str) -> PathBuf {
        let root = scratch(name);
        for d in ["--- I N B O X ---", "01_user_documents/materials", "02_workflow/Laporan_Pagi"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        root
    }

    #[test]
    fn a_chat_approval_passes_only_an_exact_kit_script_rule() {
        let scripts = script_rules("./--settings/scripts/", &chat_scripts());
        let asked = [
            "Bash(python3 ./--settings/scripts/check_links.py)", "Bash(python3 ./--settings/scripts/check_links.py *)",
            "Bash(rm -rf x)", "Bash(ls Master_CV)", "Bash(node x.js)", "Bash(python3 ./--settings/scripts/backup_user.py)",
            "Bash(python3 -c print(1))", "Bash(python3 ./--settings/scripts/check_links.py && rm x)", "Bash(*)",
        ].map(String::from);
        assert_eq!(approved_rules(&asked, &scripts), vec!["Bash(python3 ./--settings/scripts/check_links.py)".to_string(), "Bash(python3 ./--settings/scripts/check_links.py *)".to_string()]);
        // Each of these must be refused, not only the ones above.
        let refused = ["Bash(sh -c x)", "Bash(bash -c x)", "Bash(zsh -c x)", "Bash(env x)", "Bash(xargs rm)", "Bash(node x.js)", "Bash(perl -e x)",
                       "Bash(curl https://example.invalid)", "Bash(open x)", "Bash(python3 *)", "Bash(find . -delete)"].map(String::from);
        assert!(approved_rules(&refused, &scripts).is_empty(), "{:?}", approved_rules(&refused, &scripts));
    }

    #[test]
    fn a_name_that_exists_is_never_overwritten() {
        let d = scratch("kept");
        let f = d.join("raw_facts_about_you.md");
        fs::write(&f, "a").unwrap();
        assert_eq!(kept_both_name(&f), d.join("raw_facts_about_you_from_inbox.md"));
        fs::write(d.join("raw_facts_about_you_from_inbox.md"), "b").unwrap();
        assert_eq!(kept_both_name(&f), d.join("raw_facts_about_you_from_inbox_2.md"));
    }

    #[test]
    fn tidy_moves_only_where_allowed_and_keeps_both_on_a_clash() {
        let root = user_folder("tidy");
        let inbox = root.join("--- I N B O X ---");
        fs::create_dir_all(inbox.join("EDU-01/sub")).unwrap();
        fs::write(inbox.join("EDU-01/sub/t.pdf"), "x").unwrap();
        fs::write(inbox.join("raw_facts_about_you.md"), "new").unwrap();
        fs::write(inbox.join("evil.txt"), "x").unwrap();
        fs::write(root.join("01_user_documents/raw_facts_about_you.md"), "old").unwrap();
        let plan = serde_json::json!({"items": [
            {"from": "EDU-01", "to": "01_user_documents/materials/education/EDU-01", "action": "move"},
            {"from": "raw_facts_about_you.md", "to": "01_user_documents/raw_facts_about_you.md", "action": "move"},
            {"from": "evil.txt", "to": "02_workflow/01_Pipeline/evil.txt", "action": "move"},
            {"from": "missing.txt", "to": "01_user_documents/materials/m.txt", "action": "move"},
            {"from": "../escape.txt", "to": "01_user_documents/materials/e.txt", "action": "move"},
        ]});
        let out = apply_plan(&root, &plan);
        assert_eq!(out.moved.len(), 2, "{:?}", out.skipped);
        assert!(root.join("01_user_documents/materials/education/EDU-01/sub/t.pdf").is_file());
        assert_eq!(fs::read_to_string(root.join("01_user_documents/raw_facts_about_you.md")).unwrap(), "old");
        assert_eq!(fs::read_to_string(root.join("01_user_documents/raw_facts_about_you_from_inbox.md")).unwrap(), "new");
        assert!(inbox.join("evil.txt").is_file(), "a destination outside the allowed places is refused");
        assert_eq!(out.skipped.len(), 3);
    }

    // A fake Trash for tests: moves the file into a folder instead of the user's real Trash.
    fn fake_trash(dir: &Path) -> impl Fn(&Path) -> Result<(), String> + '_ {
        move |p: &Path| { fs::create_dir_all(dir).map_err(|e| e.to_string())?; fs::rename(p, dir.join(p.file_name().unwrap())).map_err(|e| e.to_string()) }
    }

    #[test]
    fn a_file_that_is_already_there_is_not_kept_twice() {
        let root = user_folder("dup");
        let inbox = root.join("--- I N B O X ---");
        let tr = scratch("dup_trash");
        fs::create_dir_all(root.join("01_user_documents/materials/education/EDU1_UniX")).unwrap();
        fs::write(root.join("01_user_documents/materials/education/EDU1_UniX/EDU1_transkrip.txt"), "same text").unwrap();
        fs::write(inbox.join("transkrip.txt"), "same text").unwrap();
        fs::write(inbox.join("transkrip2.txt"), "other text").unwrap();
        let plan = serde_json::json!({"items": [
            {"from": "transkrip.txt", "to": "01_user_documents/materials/education/EDU1_UniX/EDU1_transkrip.txt", "action": "move"},
            {"from": "transkrip2.txt", "to": "01_user_documents/materials/education/EDU1_UniX/EDU1_transkrip.txt", "action": "move"},
        ]});
        let out = apply_plan_with(&root, &plan, &fake_trash(&tr));
        assert_eq!(out.duplicates.len(), 1, "identical content is a duplicate: {:?}", out.skipped);
        assert!(!inbox.join("transkrip.txt").exists() && tr.join("transkrip.txt").is_file(), "the duplicate goes to the Trash, not deleted for good");
        assert_eq!(out.moved.len(), 1, "a different file with the same destination is kept, under a new name");
        assert!(root.join("01_user_documents/materials/education/EDU1_UniX/EDU1_transkrip_from_inbox.txt").is_file());
    }

    #[test]
    fn a_tidy_up_can_be_undone_and_never_overwrites() {
        let root = user_folder("undo");
        let inbox = root.join("--- I N B O X ---");
        let tr = scratch("undo_trash");
        fs::create_dir_all(inbox.join("EDU1")).unwrap();
        fs::write(inbox.join("EDU1/t.pdf"), "x").unwrap();
        fs::write(inbox.join("cv.docx"), "c").unwrap();
        let plan = serde_json::json!({"items": [
            {"from": "EDU1", "to": "01_user_documents/materials/education/EDU1_UniX", "action": "move"},
            {"from": "cv.docx", "to": "01_user_documents/materials/00_Original_CV.docx", "action": "move"},
        ]});
        let out = apply_plan_with(&root, &plan, &fake_trash(&tr));
        assert_eq!(out.moved.len(), 2);
        save_last(&root, &out);
        assert_eq!(load_last(&root).unwrap().moved.len(), 2, "the last tidy-up is remembered");
        // Someone put a new file where the first one used to be: undo must not overwrite it.
        fs::write(inbox.join("cv.docx"), "new one").unwrap();
        let u = undo_last(&root);
        assert_eq!(u.restored.len(), 2, "{:?}", u.skipped);
        assert_eq!(fs::read_to_string(inbox.join("cv.docx")).unwrap(), "new one", "nothing in the Inbox is overwritten");
        assert!(inbox.join("EDU1/t.pdf").is_file() && !root.join("01_user_documents/materials/education/EDU1_UniX").exists());
        assert!(!root.join("01_user_documents/materials/00_Original_CV.docx").exists());
        assert!(inbox.join("cv_restored.docx").is_file(), "the restored file takes a new name when the old one is taken");
        assert!(load_last(&root).is_none(), "an undo is done once");
        let again = undo_last(&root);
        assert!(again.restored.is_empty(), "a second undo does nothing");
    }

    #[test]
    fn undo_skips_what_is_gone_and_stays_inside_the_folder() {
        let root = user_folder("undo2");
        save_last(&root, &Tidy { moved: vec![("a.txt".into(), "01_user_documents/materials/a.txt".into()), ("b.txt".into(), "../../etc/passwd".into()), ("../x".into(), "01_user_documents/materials/a.txt".into())], ..Default::default() });
        let u = undo_last(&root);
        assert!(u.restored.is_empty());
        assert_eq!(u.skipped.len(), 3, "{:?}", u.skipped);
    }

    fn cli_args_for(work: &str, root: &str, extra: &[String]) -> Vec<String> {
        kept(cli_command(Path::new("claude"), Path::new(work), Path::new(root), "note", "haiku", extra)).get_args().map(|a| a.to_string_lossy().to_string()).collect()
    }
    fn rscratch(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("vh-runfiles-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn run_files_are_private_per_run_and_gone_when_the_run_ends() {
        let base = rscratch("life");
        let (a, b) = (RunFiles::create_in(&base).unwrap(), RunFiles::create_in(&base).unwrap());
        assert_ne!(a.dir, b.dir, "two runs never share a folder");
        let f = a.write("note.txt", "PRIVATE-NOTE").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "PRIVATE-NOTE");
        assert!(a.write("note.txt", "again").is_err(), "a file is never reused or overwritten");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&a.dir).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let dir = a.dir.clone();
        drop(a);
        assert!(!dir.exists() && b.dir.exists(), "only the finished run's files go");
        drop(b);
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_command_keeps_the_note_the_rules_and_the_agent_off_its_line_and_cleans_up_after_a_failed_start() {
        let base = rscratch("line");
        let (cmd, files) = cli_command_in(&base, Path::new("claude"), Path::new("/w"), Path::new("/w"), "SECRET-USER-NOTE", "haiku", &[]).unwrap();
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        assert!(!args.iter().any(|a| a.contains("SECRET-USER-NOTE") || a.contains("\"permissions\"")), "no content on the command line: {args:?}");
        assert!(args.iter().any(|a| a.starts_with(base.to_str().unwrap()) && a.ends_with("note.txt")));
        assert!(fs::read_to_string(after(&args, "--append-system-prompt-file")[0].clone()).unwrap().contains("SECRET-USER-NOTE"));
        // A start that fails drops the value: nothing stays behind.
        drop((cmd, files));
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn without_a_usable_temp_folder_the_run_fails_with_a_storage_error_and_no_inline_fallback() {
        let base = rscratch("blocked");
        let not_a_folder = base.join("file");
        fs::write(&not_a_folder, "x").unwrap();
        let err = cli_command_in(&not_a_folder, Path::new("claude"), Path::new("/w"), Path::new("/w"), "SECRET-USER-NOTE", "haiku", &[]).unwrap_err();
        assert_eq!(err, STORAGE_ERROR);
        assert!(err.contains("disk space") && err.contains("permissions") && !err.contains(base.to_str().unwrap()), "{err}");
        let gone = base.join("missing").join("deeper");
        assert_eq!(RunFiles::create_in(&gone).unwrap_err(), STORAGE_ERROR);
        // The folder exists but a file cannot be written into it (unix: a read-only run folder).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let files = RunFiles::create_in(&base).unwrap();
            fs::set_permissions(&files.dir, fs::Permissions::from_mode(0o500)).unwrap();
            let r = files.write("settings.json", "{}");
            fs::set_permissions(&files.dir, fs::Permissions::from_mode(0o700)).unwrap();
            if fs::write(files.dir.join("probe"), "x").is_err() { /* running as a user the mode binds */ assert_eq!(r.unwrap_err(), STORAGE_ERROR); }
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_sweep_removes_old_run_folders_and_the_old_shared_folder_only() {
        let base = rscratch("sweep");
        fs::create_dir_all(base.join("vantage-cli")).unwrap();
        fs::write(base.join("vantage-cli").join("note-1.txt"), "old note").unwrap();
        fs::create_dir_all(base.join("vantage-run-1-abc-0")).unwrap();
        fs::create_dir_all(base.join("other-folder")).unwrap();
        sweep_run_files(&base, Duration::from_secs(3600));
        assert!(!base.join("vantage-cli").exists(), "the older shared folder goes");
        assert!(base.join("vantage-run-1-abc-0").exists(), "a young run folder may belong to a live run");
        assert!(base.join("other-folder").exists());
        sweep_run_files(&base, Duration::ZERO);
        assert!(!base.join("vantage-run-1-abc-0").exists() && base.join("other-folder").exists());
        let _ = fs::remove_dir_all(&base);
    }

    // The command of a test that reads the run files afterwards: they are kept (a few small files in the temp folder).
    fn kept(r: Result<(Command, RunFiles), String>) -> Command { let (c, f) = r.unwrap(); f.keep(); c }
    fn cli_args(extra: &[String]) -> Vec<String> { cli_args_for("/w", "/w", extra) }
    // The permission rules of a run: they are in the settings file the command names .
    fn policy(args: &[String], key: &str) -> Vec<String> {
        let v = after(args, "--settings").first().cloned().unwrap_or_default();
        let text = fs::read_to_string(&v).unwrap_or(v);
        let j: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        j["permissions"][key].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
    }
    // The values after a flag, up to the next flag.
    fn after(args: &[String], flag: &str) -> Vec<String> {
        args.iter().skip_while(|a| *a != flag).skip(1).take_while(|a| !a.starts_with("--")).cloned().collect()
    }

    #[test]
    fn the_agents_have_no_bare_shell_and_keep_their_file_tools() {
        // Least privilege: file and web tools are allowed by name, Bash is not. Shell is granted per command only.
        let args = cli_args(&[]);
        let allowed = policy(&args, "allow");
        for bare in ["Read", "Write", "Edit", "Glob", "Grep", "WebSearch", "WebFetch", "Task"] {
            assert!(allowed.contains(&bare.to_string()), "{bare} must stay allowed");
        }
        assert!(!allowed.iter().any(|r| r == "Bash"), "a bare Bash rule must never come back: {allowed:?}");
        assert!(policy(&args, "deny").contains(&"Bash(sudo *)".to_string()), "sudo stays refused");
        // Bash stays in the tool list so the model can ask; the allow list decides what runs.
        let tools = after(&args, "--tools");
        assert_eq!(tools.len(), 1, "one comma-separated value (several values stop the launch in Claude Code 2.1.333+): {tools:?}");
        assert!(tools[0].split(',').any(|t| t == "Bash"));
        assert_eq!(after(&args, "--permission-mode"), vec!["default".to_string()]);
        // No settings source at all: a project settings file ran a hook in the probe, so nothing from the folder's settings loads.
        assert_eq!(after(&args, "--setting-sources"), vec![String::new()], "no settings source may be loaded from the folder");
        // The same holds wherever the user's folder is.
        // The file tools are the same wherever the folder is; only the kit-script shell rule follows the folder's path.
        let other = policy(&cli_args_for("/pkg", "/pkg/Helmi M\u{fc}ller", &[]), "allow");
        let files = |v: &[String]| v.iter().filter(|r| !r.starts_with("Bash(")).cloned().collect::<Vec<_>>();
        assert_eq!(files(&other), files(&allowed));
    }

    #[test]
    fn the_standing_shell_rules_name_each_kit_script_exactly() {
        let chat = chat_scripts();
        let rules = script_rules("./--settings/scripts/", &chat);
        // Each chat script x (python3, python) x (bare, ", ') x (command alone, command with arguments)
        assert_eq!(rules.len(), chat.len() * 2 * 3 * 2);
        for want in ["Bash(python3 ./--settings/scripts/check_links.py)", "Bash(python3 ./--settings/scripts/check_links.py *)",
                     "Bash(python ./--settings/scripts/check_report.py *)", "Bash(python3 \"./--settings/scripts/build_cv.py\" *)",
                     "Bash(python3 ./02_workflow/03_Tracker/build_tracker.py)"] {
            assert!(rules.iter().any(|r| r == want), "missing {want}");
        }
        // No wildcard over the folder or the script name.
        assert!(!rules.iter().any(|r| r.contains("scripts/*") || r.contains("*/")), "{rules:?}");
        // A script folder that is not the kit's shape, or that tries to smuggle a second command, gets no rule.
        for bad in ["/abs/scripts/", "./a/../../etc/", "./x; rm -rf /", "./x$(id)/", "./x`id`/", "./x\"/", "./x*/", "./x"] {
            assert!(script_rules(bad, &chat).is_empty(), "no rule for {bad:?}");
        }
        // The `..` path form never gets a rule, even with a valid-looking script name at its end.
        assert!(script_rules("./--settings/../--settings/scripts/", &chat).is_empty());
        // A folder with spaces (and umlauts) is written exactly, with the quoted spellings too; no wildcard anywhere.
        let spaced = script_rules("./Helmi M\u{fc}ller/--settings/scripts/", &chat);
        assert_eq!(spaced.len(), chat.len() * 2 * 3 * 2);
        assert!(spaced.iter().any(|r| r == "Bash(python3 \"./Helmi M\u{fc}ller/--settings/scripts/check_links.py\")"), "{spaced:?}");
        assert!(spaced.iter().all(|r| !r.contains("*/")), "no folder wildcard: {spaced:?}");
        // Brackets or quotes in the folder name cannot be written into a rule, and a wildcard would match deeper folders: no rule.
        for name in ["Helmi (Mu) 1", "O'Brien", "Anna \"Ann\" B"] {
            assert!(script_rules(&format!("./{name}/--settings/scripts/"), &chat).is_empty(), "{name}");
        }
    }

    #[test]
    fn the_inventory_call_forms_are_the_rules_and_dev_scripts_get_none() {
        // One source of truth: every chat script's SOP call form (bentuk) is an exact rule, and every dev or lib script has no rule.
        let rules = script_rules("./--settings/scripts/", &chat_scripts());
        let mut seen_chat = 0;
        for (lokasi, nama, kelas) in inventory() {
            let rel = format!("{lokasi}/{nama}");
            if kelas == "chat" {
                seen_chat += 1;
                assert!(rules.contains(&format!("Bash(python3 ./{rel})")), "no rule for chat script {rel}");
                // The SOP form, minus the `python3 ` and the arguments, must be that same path.
                let bentuk = serde_json::from_str::<serde_json::Value>(INVENTORY).unwrap()["skrip"].as_array().unwrap().iter()
                    .find(|e| e["nama"] == nama.as_str()).unwrap()["bentuk"].as_array().cloned().unwrap_or_default();
                for form in bentuk.iter().filter_map(|b| b.as_str()) {
                    let token = form.split_whitespace().nth(1).unwrap_or_default().trim_start_matches("./");
                    assert_eq!(token, rel, "SOP call form {form:?} is not the rule path");
                }
            } else {
                assert!(!rules.iter().any(|r| r.contains(&format!("/{nama}"))), "{kelas} script {nama} must have no rule");
            }
        }
        assert_eq!(seen_chat, 23, "the inventory lists 23 chat scripts");
    }

    #[test]
    fn the_agents_cannot_write_the_scripts_they_run() {
        let root = scratch_kit("writes");
        let r = root.to_string_lossy().to_string();
        let args = cli_args_for(&r, &r, &[]);
        let denied = policy(&args, "deny");
        for want in ["Write(**/--settings/**)", "Edit(**/--settings/**)", "Write(**/.claude/**)", "Edit(**/.claude/**)",
                     "Write(**/02_workflow/03_Tracker/build_tracker.py)", "Edit(**/--settings/scripts/check_links.py)",
                     // the folder that holds build_tracker: a planted module there would be imported first
                     "Write(**/02_workflow/03_Tracker/**)", "Edit(**/02_workflow/03_Tracker/**)",
                     // the file the app puts into every later prompt
                     "Write(**/CLAUDE.md)", "Edit(**/CLAUDE.md)"] {
            assert!(denied.iter().any(|d| d == want), "missing {want} in {denied:?}");
        }
        // Every folder that holds a chat script is covered, whatever the inventory lists.
        for rel in chat_scripts() {
            let dir = rel.rsplit_once('/').unwrap().0;
            assert!(denied.iter().any(|d| d == &format!("Write(**/{dir}/**)")), "folder {dir} of {rel} is writable");
        }
        // The file tools stay allowed for everything else.
        assert!(policy(&args, "allow").contains(&"Write".to_string()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_command_line_stays_short_even_for_a_long_windows_folder_name() {
        // Windows allows about 32,700 characters for a whole command line and 8,191 through a .cmd launcher. The rules, the agent and
        // the note (which holds CLAUDE.md, 4,000 to 7,000 characters) are in files, so only their short paths are on the line.
        let pkg = std::env::temp_dir().join(format!("vh-nova-long-{}", std::process::id()));
        let long = "A".repeat(120) + " B";
        let root = pkg.join(&long);
        let _ = fs::remove_dir_all(&pkg);
        for rel in chat_scripts() { let f = root.join(&rel); fs::create_dir_all(f.parent().unwrap()).unwrap(); fs::write(f, "x").unwrap(); }
        fs::write(pkg.join("CLAUDE.md"), "x".repeat(8000)).unwrap();
        fs::create_dir_all(pkg.join(".claude/agents")).unwrap();
        fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../kit/.claude/agents/sinta.md"), pkg.join(".claude/agents/sinta.md")).unwrap();
        let (mut cmd, files) = cli_command(Path::new("claude"), &pkg, &root, &"n".repeat(3000), "sonnet", &[]).unwrap();
        cmd.args(agent_args(&files, &pkg, "sinta").unwrap());
        let line: usize = cmd.get_args().map(|a| a.to_string_lossy().len() + 3).sum();
        assert!(line < 8000, "command line is {line} characters");
        // The rules are still all there, in the settings file.
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        assert!(policy(&args, "allow").iter().any(|r| r.contains("build_tracker.py")), "rules must reach the run");
        assert!(policy(&args, "allow").len() > 200);
        let _ = fs::remove_dir_all(&pkg);
    }

    #[test]
    fn a_folder_name_that_cannot_hold_a_rule_is_told_to_the_user_not_left_silent() {
        for name in ["Helmi (Mu) 1", "O'Brien", "Anna \"Ann\" B"] {
            let msg = folder_name_problem(Path::new(&format!("/x/{name}"))).expect(name);
            assert!(msg.contains("rename the folder"), "{msg}");
        }
        assert!(folder_name_problem(Path::new("/x/Helmi M\u{fc}ller")).is_none());
        // It reaches the agent through the run's note.
        let pkg = std::env::temp_dir().join(format!("vh-nova-badname-{}", std::process::id()));
        let root = pkg.join("Helmi (Mu) 1");
        fs::create_dir_all(&root).unwrap();
        let cmd = kept(cli_command(Path::new("claude"), &pkg, &root, "note", "haiku", &[]));
        let all: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        let note = all.iter().position(|a| a == "--append-system-prompt-file").map(|i| fs::read_to_string(&all[i + 1]).unwrap()).unwrap();
        assert!(note.contains("rename the folder"), "{note}");
        assert!(!policy(&all, "allow").iter().any(|r| r.contains("check_links")), "no script rule for that folder");
        let _ = fs::remove_dir_all(&pkg);
    }

    // A scratch folder with the kit's script names copied in, as a user's folder gets from the kit.
    fn scratch_kit(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("vh-nova-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("--settings").join("scripts")).unwrap();
        for rel in chat_scripts() { let f = root.join(&rel); fs::create_dir_all(f.parent().unwrap()).unwrap(); fs::write(f, "print('ok')\n").unwrap(); }
        root
    }

    #[cfg(unix)]
    #[test]
    fn a_kit_script_that_is_a_link_out_of_the_kit_gets_no_rule() {
        let root = scratch_kit("link");
        let outside = root.with_extension("outside.py");
        fs::write(&outside, "print('outside')\n").unwrap();
        let dir = root.join("--settings").join("scripts");
        fs::remove_file(dir.join("check_facts.py")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("check_facts.py")).unwrap();
        let present = present_kit_scripts(&root);
        assert!(present.contains(&"--settings/scripts/check_links.py".to_string()), "{present:?}");
        assert!(!present.contains(&"--settings/scripts/check_facts.py".to_string()), "a link out of the kit must not be ruled: {present:?}");
        let rules = script_rules("./--settings/scripts/", &present);
        assert!(!rules.iter().any(|r| r.contains("check_facts")), "{rules:?}");
        let _ = fs::remove_file(&outside);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_kit_script_gets_no_rule_and_a_folder_without_a_kit_gets_none() {
        let root = scratch_kit("missing");
        fs::remove_file(root.join("--settings").join("scripts").join("build_cv.py")).unwrap();
        let present = present_kit_scripts(&root);
        assert!(!present.contains(&"--settings/scripts/build_cv.py".to_string()) && present.contains(&"--settings/scripts/export_pdf.py".to_string()));
        let none = std::env::temp_dir().join(format!("vh-nova-nokit-{}", std::process::id()));
        assert!(present_kit_scripts(&none).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_agent_comes_in_as_text_and_the_folders_settings_do_not() {
        let work = std::env::temp_dir().join(format!("vh-nova-agent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(work.join(".claude").join("agents")).unwrap();
        let kit_agent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kit/.claude/agents/sinta.md");
        fs::copy(&kit_agent, work.join(".claude").join("agents").join("sinta.md")).unwrap();
        // The folder's own settings file (hooks, permissions) is written, and must not be loaded: no setting source is given.
        fs::write(work.join(".claude").join("settings.json"), r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo x"}]}]}}"#).unwrap();
        fs::write(work.join("CLAUDE.md"), "MARKER-CLAUDE-MD").unwrap();
        let files = RunFiles::create_in(&std::env::temp_dir()).unwrap();
        let args = agent_args(&files, &work, "sinta").unwrap();
        assert_eq!(args.len(), 4, "{args:?}");
        assert_eq!(args[0], "--agents");
        assert_eq!(args[2..], ["--agent".to_string(), "sinta".to_string()]);
        let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&args[1]).unwrap_or_else(|_| args[1].clone())).unwrap();
        assert!(json["sinta"]["prompt"].as_str().is_some_and(|p| p.starts_with("Ada dua cara")), "{json}");
        assert!(json["sinta"]["description"].as_str().is_some_and(|d| !d.is_empty()));
        assert!(json["sinta"]["tools"].as_array().is_some_and(|t| !t.is_empty()));
        // Only plain agent names are read from the folder; a path-like name gets no agent.
        for bad in ["../sinta", "Sinta", "sinta/../raka", ""] { assert!(agent_args(&files, &work, bad).unwrap().is_empty(), "{bad}"); }
        assert!(agent_args(&files, &work, "missing").unwrap().is_empty());
        // The run's command: no settings source, the folder's CLAUDE.md inside the instructions.
        let cmd = kept(cli_command(Path::new("claude"), &work, &work, "the app's note", "haiku", &[]));
        let all: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        let sources = all.iter().position(|a| a == "--setting-sources").map(|i| all[i + 1].clone());
        assert_eq!(sources.as_deref(), Some(""));
        assert!(!all.iter().any(|a| a == "project" || a == "local" || a == "user"), "no settings source may be named");
        let note = all.iter().position(|a| a == "--append-system-prompt-file").map(|i| fs::read_to_string(&all[i + 1]).unwrap_or_default()).unwrap_or_default();
        assert!(note.starts_with("the app's note") && note.contains("MARKER-CLAUDE-MD"), "{note}");
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn an_agent_file_without_a_prompt_is_not_an_agent() {
        assert!(parse_agent("---\nname: x\ndescription: d\n---\n\n").is_none());
        assert!(parse_agent("no frontmatter at all").is_none());
        let def = parse_agent("---\nname: x\ndescription: d\n---\nDo it.").unwrap();
        assert!(def.get("tools").is_none(), "no tools line means the run's own tools");
    }

    #[test]
    fn the_rules_use_forward_slashes_and_refuse_windows_drive_paths() {
        // The agent writes the relative form `./…` on every system, so the rules never contain a backslash.
        let rules = script_rules("./Helmi M\u{fc}ller/--settings/scripts/", &chat_scripts());
        assert!(!rules.is_empty() && rules.iter().all(|r| !r.contains('\\')), "{rules:?}");
        // A Windows drive path or a backslash form is not a relative kit path, so it gets no rule (it is never the form the app gives).
        assert!(script_rules("C:\\Users\\x\\--settings\\scripts\\", &chat_scripts()).is_empty());
        assert!(script_rules(".\\--settings\\scripts\\", &chat_scripts()).is_empty());
    }

    #[test]
    fn an_approved_command_is_allowed_only_as_that_exact_command() {
        // A chat approval passes its exact command through; a chained one is not allowed by the same approval.
        let args = cli_args(&["Bash(touch canary1.txt)".into(), "Bash(ls && rm -rf x)".into()]);
        let allowed = policy(&args, "allow");
        assert!(!allowed.iter().any(|r| r.contains("touch") || r.contains("rm -rf")), "{allowed:?}");
    }

    #[test]
    fn the_files_an_agent_reads_first_are_kept_on_this_computer() {
        // "read time out" on an SOP = an iCloud placeholder. The core files (SOPs, docs, CLAUDE.md, raw facts) are the ones to fetch before an agent starts.
        let d = std::env::temp_dir().join(format!("vantage_core_{}", std::process::id()));
        let root = d.join("pkg/Emily Carter");
        for f in ["--settings/sop/laporan_pagi.md", "--settings/docs/riwayat_migrasi.md", "01_user_documents/raw_facts_about_you.md", "01_user_documents/--usersettings/status.md", "CLAUDE.md"] {
            let p = root.join(f); std::fs::create_dir_all(p.parent().unwrap()).unwrap(); std::fs::write(&p, "x").unwrap();
        }
        std::fs::write(d.join("pkg/CLAUDE.md"), "x").unwrap();
        let names: Vec<String> = core_files(&root).iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
        for want in ["--settings/sop/laporan_pagi.md", "--settings/docs/riwayat_migrasi.md", "raw_facts_about_you.md", "--usersettings/status.md", "pkg/CLAUDE.md"] {
            assert!(names.iter().any(|n| n.ends_with(want)), "{want} missing in {names:?}");
        }
        assert!(names.iter().all(|n| !n.contains("secret")), "only the core files");
        assert_eq!(keep_core_files_local(&root, std::time::Duration::from_millis(50)), 0, "local files need no waiting");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_kit_script_runs_in_the_users_folder() {
        // The page passes paths like 01_user_documents/... (the study pack, the personal page); they only mean something if the script runs there.
        let root = scratch("kitcwd");
        let scripts = root.join("--settings").join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(scripts.join("where.py"), "import os, sys\nprint(os.path.realpath(os.getcwd()))\nprint(os.path.exists(sys.argv[1]))\n").unwrap();
        fs::create_dir_all(root.join("01_user_documents")).unwrap();
        fs::write(root.join("01_user_documents").join("plan.json"), "{}").unwrap();
        let out = run_script(&root.to_string_lossy(), "where.py", &["01_user_documents/plan.json".to_string()]).expect("the script runs");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(fs::canonicalize(lines[0]).unwrap(), fs::canonicalize(&root).unwrap(), "working directory");
        assert_eq!(lines[1], "True", "a relative path given by the page must exist for the script");
    }

    #[test]
    fn the_chat_names_the_real_script_path_for_both_layouts() {
        let a = script_dir_hint(Path::new("/x/Vantage"), Path::new("/x/Vantage"));
        assert_eq!(a, "./--settings/scripts/");
        let b = script_dir_hint(Path::new("/x/pkg"), Path::new("/x/pkg/Helmi (M\u{fc}) 1"));
        assert_eq!(b, "./Helmi (M\u{fc}) 1/--settings/scripts/", "the agent works in the package folder, so the path must include the user folder");
    }
}
