// The daily Morning Report as a real task of the operating system: a launchd agent on macOS, a Task Scheduler task on Windows.
// The OS starts this same program with `--run-report <folder>` at the chosen time, even when the Vantage window is closed.
// That run has no window: it starts Claude Code as Sinta (the same way the chat does), waits for the report, and records
// the outcome in --usersettings/report_run.json, which the Morning report page shows ("Next", "Last", or why it failed).
use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::BufReader,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime},
};

pub const FLAG: &str = "--run-report";
const LABEL: &str = "app.vantage.morning-report";
#[cfg_attr(not(windows), allow(dead_code))]
const TASK: &str = "VantageMorningReport";
// What the run asks Sinta to do. Must say the same as the "Find jobs now" button (ui/i18n.js, `runreport`); a test checks it.
const PROMPT: &str = "Run the Morning Report now with my search settings (--usersettings/search_settings.json), following sop/laporan_pagi.md.";
fn note(work: &Path, root: &Path) -> String {
    let profile = root.display();
    let policy = crate::nova::shell_policy(&crate::nova::script_dir_hint(work, root));
    format!("You are running unattended: the daily scheduled Morning Report of the Vantage desktop app. Nobody is reading this chat. \
Do the whole Morning Report (search, check the fit, write the report files) as the SOP says, then stop. If something is missing, write what you could not do into the report instead of asking a question. \
The user's Vantage folder is exactly `{profile}`; use this full path. {policy} \
Unattended, never install a package or program and never change this computer: if a script needs something that is missing, write that into the report and stop. Never use sudo and never delete the user's files.")
}
const ATTEMPTS: u32 = 3;
const RETRY_WAIT: Duration = Duration::from_secs(10 * 60);
const RUN_LIMIT: Duration = Duration::from_secs(45 * 60);

fn settings_dir(root: &Path) -> PathBuf {
    root.join("01_user_documents").join("--usersettings")
}
fn state_path(root: &Path) -> PathBuf {
    settings_dir(root).join("report_run.json")
}
fn lock_path(root: &Path) -> PathBuf {
    settings_dir(root).join("report_run.lock")
}

// "07:30" -> (7, 30)
pub fn parse_time(t: &str) -> Option<(u32, u32)> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && t.trim().len() == 5).then_some((h, m))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

// ---- What the page shows: the state of the last run, kept next to the user's other settings.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct RunState {
    pub start: i64,
    pub end: i64,
    pub ok: bool,
    pub error: String,
    // Tools Claude Code was not allowed to use during the run (names only: never a command, a path or an input).
    #[serde(default)]
    pub denied: Vec<String>,
    // Today's report on disk is valid but its skipped work is still not resolved. It survives a later run that fails before Sinta
    // starts (login, version, storage), which has no refused-tool list of its own, so the next retry cannot reuse the old report.
    #[serde(default)]
    pub incomplete: bool,
}
pub fn read_state(root: &Path) -> RunState {
    fs::read_to_string(state_path(root)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}
fn write_state(root: &Path, s: &RunState) {
    let _ = fs::create_dir_all(settings_dir(root));
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = fs::write(state_path(root), t);
    }
}
fn now_ts() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// The next time the task fires, as a unix timestamp.
pub fn next_run(now: NaiveDateTime, h: u32, m: u32) -> NaiveDateTime {
    let t = now.date().and_hms_opt(h, m, 0).unwrap_or(now);
    if t > now { t } else { t + chrono::Duration::days(1) }
}
fn local_ts(n: NaiveDateTime) -> i64 {
    Local.from_local_datetime(&n).earliest().map(|d| d.timestamp()).unwrap_or(0)
}

// Whether today already has a finished Morning Report (a manual run counts: the day is not searched twice).
// "Finished" means the kit's own validator says OK: the same check (--settings/scripts/check_report.py) the kit runs
// before it builds the report, so the scheduler and the kit cannot disagree. If the validator cannot run, the report
// does not count and the run is reported as not done.
pub fn report_exists_on(root: &Path, day: NaiveDate) -> bool {
    report_files(root, day).iter().any(|report| kit_validator_ok(root, report))
}
fn report_files(root: &Path, day: NaiveDate) -> Vec<PathBuf> {
    let dir = root.join("02_workflow").join("Laporan_Pagi").join(day.format("%Y-%m-%d").to_string());
    let Ok(files) = fs::read_dir(dir) else { return vec![] };
    files.flatten().map(|entry| entry.path()).filter(|path| {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        name.contains("Laporan_Pagi") && name.ends_with(".json") && path.is_file()
    }).collect()
}
// A report file as it was (name, last change, size): a redo is judged against these.
type Stamp = (PathBuf, Option<SystemTime>, u64);
fn report_stamps(root: &Path, day: NaiveDate) -> Vec<Stamp> {
    report_files(root, day).into_iter().map(|p| { let m = fs::metadata(&p).ok(); (p, m.as_ref().and_then(|m| m.modified().ok()), m.map(|m| m.len()).unwrap_or(0)) }).collect()
}
// True only when this run wrote or rewrote a report the kit validator accepts: a file that is new, or one that changed since `before`.
fn fresh_report_exists(root: &Path, day: NaiveDate, before: &[Stamp]) -> bool {
    report_stamps(root, day).iter().any(|st| !before.contains(st) && kit_validator_ok(root, &st.0))
}

// Runs the kit validator on one report file. True only when it prints OK and exits 0.
fn kit_validator_ok(root: &Path, report: &Path) -> bool {
    let script = root.join("--settings").join("scripts").join("check_report.py");
    if !script.is_file() { return false; }
    let Ok(py) = crate::pyfind::for_kit_scripts() else { return false };
    let mut c = Command::new(py);
    crate::quiet(&mut c);
    let Ok(out) = c.current_dir(root).arg(&script).arg(report).output() else { return false };
    out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "OK"
}
fn keywords_set(root: &Path) -> bool {
    fs::read_to_string(settings_dir(root).join("search_settings.json")).ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["kata_kunci"].as_array().map(|a| a.iter().any(|k| k.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false))))
        .unwrap_or(false)
}

// ---- macOS: ~/Library/LaunchAgents/app.vantage.morning-report.plist
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn plist_xml(exe: &str, root: &str, h: u32, m: u32, log: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>{LABEL}</string>\n  <key>ProgramArguments</key>\n  <array>\n    <string>{}</string>\n    <string>{FLAG}</string>\n    <string>{}</string>\n  </array>\n  <key>StartCalendarInterval</key>\n  <dict><key>Hour</key><integer>{h}</integer><key>Minute</key><integer>{m}</integer></dict>\n  <key>StandardOutPath</key><string>{}</string>\n  <key>StandardErrorPath</key><string>{}</string>\n</dict>\n</plist>\n",
        xml_escape(exe), xml_escape(root), xml_escape(log), xml_escape(log)
    )
}
// The time and folder an existing plist is set to (None when it is another folder's or unreadable).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn plist_time(text: &str, root: &str) -> Option<(u32, u32)> {
    if !text.contains(&format!("<string>{}</string>", xml_escape(root))) { return None; }
    let num = |key: &str| -> Option<u32> {
        let i = text.find(&format!("<key>{key}</key><integer>"))? + key.len() + 20;
        text[i..].split("</integer>").next()?.trim().parse().ok()
    };
    Some((num("Hour")?, num("Minute")?))
}
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn agents_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library").join("LaunchAgents")
}

// ---- Windows: a Task Scheduler task from XML (so a run missed while the PC was off starts when it is back).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn task_xml(exe: &str, root: &str, h: u32, m: u32) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n  <Triggers><CalendarTrigger><StartBoundary>2026-01-01T{h:02}:{m:02}:00</StartBoundary><Enabled>true</Enabled><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger></Triggers>\n  <Principals><Principal id=\"Author\"><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n  <Settings><StartWhenAvailable>true</StartWhenAvailable><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT3H</ExecutionTimeLimit></Settings>\n  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{FLAG} \"{}\"</Arguments></Exec></Actions>\n</Task>\n",
        xml_escape(exe), xml_escape(root)
    )
}

// `registered` is true only when the OS confirms the task (launchd loaded it / Task Scheduler finds it), never just because a file exists.
// `reason` says why it is not active, or why the last change failed (empty when all is well); `can_retry` says a try-again can help.
#[derive(Serialize, Default, Debug)]
pub struct SchedStatus {
    supported: bool,
    registered: bool,
    time: String,
    next: i64,
    last_end: i64,
    last_ok: bool,
    last_error: String,
    reason: String,
    can_retry: bool,
    last_denied: Vec<String>,
    // A run holds the lock right now: the page waits and keeps its retry button off until it ends.
    running: bool,
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new(cmd);
    c.args(args);
    crate::quiet(&mut c);
    let o = c.output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).to_string()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

#[cfg(target_os = "macos")]
fn registered_time(root: &str) -> Option<(u32, u32)> {
    plist_time(&fs::read_to_string(agents_dir().join(format!("{LABEL}.plist"))).ok()?, root)
}
// The macOS task as launchd holds it. Behind a trait, so the rules below are tested with a fake and no real launchd is touched in tests.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) trait TaskOs {
    fn bootstrap(&self, plist: &Path) -> Result<(), String>;
    fn bootout(&self);
    fn loaded(&self) -> bool;
}
#[cfg(target_os = "macos")]
struct Launchd { domain: String }
#[cfg(target_os = "macos")]
impl Launchd {
    fn new() -> Result<Self, String> { Ok(Self { domain: format!("gui/{}", run("id", &["-u"])?.trim()) }) }
}
#[cfg(target_os = "macos")]
impl TaskOs for Launchd {
    fn bootstrap(&self, plist: &Path) -> Result<(), String> { run("launchctl", &["bootstrap", &self.domain, &plist.to_string_lossy()]).map(|_| ()) }
    fn bootout(&self) { let _ = run("launchctl", &["bootout", &format!("{}/{LABEL}", self.domain)]); }
    fn loaded(&self) -> bool { run("launchctl", &["print", &format!("{}/{LABEL}", self.domain)]).is_ok() }
}

// Writes the task and starts it. The task counts as set only when launchd confirms it is loaded. When launchd refuses, the previous
// file (its time and its folder) is put back and started again, so a failed change never leaves the user with no daily task.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn mac_install(agents: &Path, xml: &str, os: &dyn TaskOs) -> Result<(), String> {
    let p = agents.join(format!("{LABEL}.plist"));
    let previous = fs::read(&p).ok();
    fs::create_dir_all(agents).map_err(|e| e.to_string())?;
    fs::write(&p, xml).map_err(|e| e.to_string())?;
    os.bootout();
    let started = os.bootstrap(&p).and_then(|_| if os.loaded() { Ok(()) } else { Err("macOS did not confirm that the task is running".to_string()) });
    match started {
        Ok(()) => Ok(()),
        Err(e) => {
            match previous {
                Some(old) => { let _ = fs::write(&p, old); let _ = os.bootstrap(&p); }
                None => { let _ = fs::remove_file(&p); }
            }
            Err(format!("The system refused the daily task: {e}"))
        }
    }
}
// Switches the task off. It is only reported off when launchd no longer has it.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn mac_remove(agents: &Path, os: &dyn TaskOs) -> Result<(), String> {
    os.bootout();
    if os.loaded() { return Err("The daily task is still running, so it was not switched off. Try again.".to_string()); }
    let _ = fs::remove_file(agents.join(format!("{LABEL}.plist")));
    Ok(())
}

#[cfg(target_os = "macos")]
fn register(root: &str, h: u32, m: u32) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let log = settings_dir(Path::new(root)).join("report_run.log");
    let xml = plist_xml(&exe.to_string_lossy(), root, h, m, &log.to_string_lossy());
    mac_install(&agents_dir(), &xml, &Launchd::new()?)
}
#[cfg(target_os = "macos")]
fn unregister(root: &str) -> Result<(), String> {
    if registered_time(root).is_none() { return Ok(()); }   // another folder's task: leave it alone
    mac_remove(&agents_dir(), &Launchd::new()?)
}
#[cfg(target_os = "macos")]
fn loaded() -> bool {
    Launchd::new().map(|o| o.loaded()).unwrap_or(false)
}

#[cfg(windows)]
fn registered_time(root: &str) -> Option<(u32, u32)> {
    let x = run("schtasks", &["/Query", "/TN", TASK, "/XML"]).ok()?;
    if !x.contains(&xml_escape(root)) { return None; }
    let i = x.find("<StartBoundary>")? + 15;
    let t = &x[i..].split("</StartBoundary>").next()?;
    parse_time(t.split('T').nth(1)?.get(0..5)?)
}
#[cfg(windows)]
fn register(root: &str, h: u32, m: u32) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let xml = task_xml(&exe.to_string_lossy(), root, h, m);
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
    for u in xml.encode_utf16() { bytes.extend_from_slice(&u.to_le_bytes()); }
    let f = std::env::temp_dir().join("vantage_morning_report_task.xml");
    fs::write(&f, bytes).map_err(|e| e.to_string())?;
    // Task Scheduler's own answer counts: the task is set only when a query finds it again (the old one stays when this fails).
    let r = run("schtasks", &["/Create", "/F", "/TN", TASK, "/XML", &f.to_string_lossy()]).map_err(|e| format!("The system refused the daily task: {e}"))
        .and_then(|_| if registered_time(root).is_some() { Ok(()) } else { Err("Task Scheduler did not confirm the daily task".to_string()) });
    let _ = fs::remove_file(&f);
    r
}
#[cfg(windows)]
fn unregister(root: &str) -> Result<(), String> {
    if registered_time(root).is_none() { return Ok(()); }
    run("schtasks", &["/Delete", "/F", "/TN", TASK]).map(|_| ())
}
#[cfg(windows)]
fn loaded() -> bool { true }

#[cfg(not(any(target_os = "macos", windows)))]
fn registered_time(_: &str) -> Option<(u32, u32)> { None }
#[cfg(not(any(target_os = "macos", windows)))]
fn register(_: &str, _: u32, _: u32) -> Result<(), String> { Err("A daily search needs macOS or Windows.".into()) }
#[cfg(not(any(target_os = "macos", windows)))]
fn unregister(_: &str) -> Result<(), String> { Ok(()) }
#[cfg(not(any(target_os = "macos", windows)))]
fn loaded() -> bool { false }

fn supported() -> bool { cfg!(any(target_os = "macos", windows)) }

// What the OS says right now, read without changing anything. A saved file that the OS does not run is reported as not active.
fn read_status(root: &str) -> SchedStatus {
    // A task that points at an old program path (the app was moved or updated) counts as not running until it is set again.
    let exe_ok = std::env::current_exe().ok().map(|e| plist_matches_exe(&e, root)).unwrap_or(true);
    status_with(root, registered_time(root), exe_ok && loaded())
}
// The status from the saved time (None = no task saved for this folder) and what the OS says (`running`). Pure, so tests can check every case.
pub(crate) fn status_with(root: &str, saved: Option<(u32, u32)>, running: bool) -> SchedStatus {
    let st = read_state(Path::new(root));
    let mut s = SchedStatus { supported: supported(), last_end: st.end, last_ok: st.ok, last_error: st.error, last_denied: st.denied, running: lock_busy(Path::new(root)).unwrap_or(false), ..Default::default() };
    if let Some((h, m)) = saved {
        s.time = format!("{h:02}:{m:02}");
        if running {
            s.registered = true;
            s.next = local_ts(next_run(Local::now().naive_local(), h, m));
        } else {
            s.reason = "The daily task is saved but the system is not running it. Press Try again.".into();
            s.can_retry = true;
        }
    }
    s
}

// The status the page polls. A saved task that is not running gets one new attempt to be set (the app was moved or updated, or macOS dropped it).
fn status_for(root: &str) -> SchedStatus {
    let s = read_status(root);
    if s.time.is_empty() || s.registered { return s; }
    let Some((h, m)) = parse_time(&s.time) else { return s };
    match register(root, h, m) {
        Ok(()) => read_status(root),
        Err(e) => { let mut again = read_status(root); again.reason = e; again.can_retry = true; again }
    }
}
#[cfg(target_os = "macos")]
fn plist_matches_exe(exe: &Path, _root: &str) -> bool {
    fs::read_to_string(agents_dir().join(format!("{LABEL}.plist"))).map(|t| t.contains(&format!("<string>{}</string>", xml_escape(&exe.to_string_lossy())))).unwrap_or(false)
}
#[cfg(not(target_os = "macos"))]
fn plist_matches_exe(_: &Path, _: &str) -> bool { true }

#[tauri::command]
pub fn sched_status(root: String) -> SchedStatus {
    status_for(&root)
}

#[tauri::command]
pub fn sched_set(root: String, on: bool, time: String) -> Result<SchedStatus, String> {
    if !supported() { return Err("A daily search needs macOS or Windows.".into()); }
    if !Path::new(&root).join("02_workflow").is_dir() { return Err("Please select your Vantage folder first.".into()); }
    if !on {
        unregister(&root)?;
        return Ok(read_status(&root));
    }
    let (h, m) = parse_time(&time).ok_or("Please choose a time like 07:00.")?;
    // A refused change is not an error for the page: it gets the real state and the reason, and the chosen time is kept.
    match register(&root, h, m) {
        Ok(()) => Ok(read_status(&root)),
        Err(e) => {
            let mut s = read_status(&root);
            if s.registered {
                s.reason = format!("The new time could not be set ({e}). The previous time still runs.");
            } else {
                s.reason = e;
                s.time = format!("{h:02}:{m:02}");
            }
            s.can_retry = true;
            Ok(s)
        }
    }
}

#[derive(Serialize, Default, Debug, PartialEq)]
pub struct SchedRunReply { started: bool, reason: String, can_retry: bool }

// "Run the last report again now" for the page: the same program and flag the daily task starts, so the same lock, state file and
// report check apply. It starts the run apart and does not wait; the outcome comes through `sched_status`.
pub(crate) fn run_now_in(root: &str, start: &dyn Fn(&str) -> Result<(), String>) -> SchedRunReply {
    let no = |reason: &str, can_retry: bool| SchedRunReply { started: false, reason: reason.into(), can_retry };
    if !Path::new(root).join("02_workflow").is_dir() { return no("Please select your Vantage folder first.", false); }
    match lock_busy(Path::new(root)) {
        Ok(true) => return no("Another run is going on.", true),
        Ok(false) => {}
        Err(_) => return no("Vantage could not check whether another run is going on. Check that the folder is writable, then try again.", true),
    }
    match start(root) { Ok(()) => SchedRunReply { started: true, reason: String::new(), can_retry: false }, Err(e) => no(&e, true) }
}
// How long a new run has to confirm that it holds the lock. A slow start (a busy disk, a virus scanner) gets time; a run that
// does not confirm in time is stopped, so it can never begin later without the page knowing.
const HANDSHAKE: Duration = Duration::from_secs(10);
const ACK_FLAG: &str = "--ack-file";
// "--ack-file <path>" from the command line, if present: the run writes that file once it holds the lock.
pub fn ack_arg(args: &[String]) -> Option<PathBuf> {
    let i = args.iter().position(|a| a == ACK_FLAG)?;
    args.get(i + 1).filter(|p| !p.starts_with("--")).map(PathBuf::from)
}
// `started` is true only on a positive sign from the new run itself: it wrote the ack file after taking the lock.
// Exit with BUSY_EXIT (lost the race), any other exit without the sign (also a crash or a signal), a failed wait and a timeout
// are all "not started", and a run that is still unconfirmed at the deadline is stopped.
pub(crate) fn handshake(child: &mut std::process::Child, ack: &Path, window: Duration) -> Result<(), String> {
    let t0 = Instant::now();
    loop {
        if ack.is_file() { return Ok(()); }
        match child.try_wait() {
            Ok(Some(st)) => {
                if ack.is_file() { return Ok(()); }   // it confirmed and was already done
                return Err(match st.code() {
                    Some(BUSY_EXIT) => "Another run is going on.".to_string(),
                    Some(2) => "Vantage could not take its run lock. Check that the folder is writable, then try again.".to_string(),
                    _ => "The run stopped before it started. Please try again.".to_string(),
                });
            }
            Ok(None) if t0.elapsed() >= window => {
                let _ = child.kill(); let _ = child.wait();
                return Err("The run did not start in time and was stopped. Please try again.".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => { let _ = child.kill(); let _ = child.wait(); return Err("The run could not be checked and was stopped. Please try again.".into()); }
        }
    }
}
static ACK_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn spawn_run(root: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|_| "Vantage could not find its own program to start the run.".to_string())?;
    let n = ACK_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let ack = settings_dir(Path::new(root)).join(format!("report_run.ack-{}-{t:x}-{n}", std::process::id()));
    let _ = fs::create_dir_all(settings_dir(Path::new(root)));
    let mut c = Command::new(exe);
    crate::quiet(&mut c);
    let mut child = c.arg(FLAG).arg(root).arg(ACK_FLAG).arg(&ack).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        .map_err(|_| "The run could not be started on this computer.".to_string())?;
    let r = handshake(&mut child, &ack, HANDSHAKE);
    let _ = fs::remove_file(&ack);
    if r.is_ok() { std::thread::spawn(move || { let _ = child.wait(); }); }   // no zombie; the run's result is in the state file
    r
}
// Runs apart from the window thread: the short handshake must not freeze the page.
#[tauri::command]
pub async fn sched_run_now(root: String) -> Result<SchedRunReply, String> {
    tauri::async_runtime::spawn_blocking(move || run_now_in(&root, &spawn_run)).await.map_err(|e| e.to_string())
}

// "--run-report <folder>" from the command line, if present.
pub fn run_report_arg(args: &[String]) -> Option<String> {
    let i = args.iter().position(|a| a == FLAG)?;
    args.get(i + 1).filter(|p| !p.starts_with("--")).cloned()
}

fn notify(text: &str) {
    #[cfg(target_os = "macos")]
    {
        let esc = text.replace('\\', "\\\\").replace('"', "'");
        let _ = run("osascript", &["-e", &format!("display notification \"{esc}\" with title \"Vantage\"")]);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = text;
}

// One attempt: Sinta runs the whole report. Returns the result and the tools Claude Code was not allowed to use (names only).
fn attempt(root: &Path, redo: bool) -> (Result<(), String>, Vec<String>) {
    let Some(bin) = crate::nova::find_claude() else { return (Err("Claude Code is not installed.".into()), vec![]) };
    let work = crate::nova::work_dir(root);
    crate::ensure_agents(&work, root);
    if let Err(e) = crate::nova::version_gate(&bin) { return (Err(e), vec![]); }
    // The run's private files live until this function ends: after the run, after a timeout and after a failed start.
    let today = Local::now().date_naive();
    let before = if redo { report_stamps(root, today) } else { vec![] };
    let (mut cmd, _files) = match crate::nova::cli_command(&bin, &work, root, &note(&work, root), "sonnet", &[]) { Ok(x) => x, Err(e) => return (Err(e), vec![]) };
    match crate::nova::agent_args(&_files, &work, "sinta") { Ok(a) => { cmd.args(a); } Err(e) => return (Err(e), vec![]) }
    cmd.args(["--max-budget-usd", "8.00"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() { Ok(c) => c, Err(e) => return (Err(crate::nova::start_error(&e)), vec![]) };
    if let Some(mut si) = child.stdin.take() { use std::io::Write; let _ = si.write_all(PROMPT.as_bytes()); }
    let (out, mut err) = match (child.stdout.take(), child.stderr.take()) {
        (Some(o), Some(e)) => (o, e),
        _ => { let _ = child.kill(); let _ = child.wait(); return (Err("No output from Claude Code.".into()), vec![]) }
    };
    let errs = std::thread::spawn(move || { let mut s = String::new(); let _ = std::io::Read::read_to_string(&mut err, &mut s); s });
    // The same parser the tests run on fixture streams: the last result line decides the error and lists the refused tools.
    let reader = std::thread::spawn(move || crate::nova::read_stream_end(BufReader::new(out)));
    let t0 = Instant::now();
    let mut wait_error: Option<String> = None;
    let mut too_long = false;
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if t0.elapsed() > RUN_LIMIT => { let _ = child.kill(); let _ = child.wait(); too_long = true; break None; }
            Ok(None) => std::thread::sleep(Duration::from_secs(3)),
            Err(e) => { wait_error = Some(e.to_string()); break None; }
        }
    };
    let end = reader.join().unwrap_or_default();
    let _ = errs.join();
    if too_long { return (Err("The search took longer than 45 minutes and was stopped.".into()), end.denied); }
    // A redo must prove itself: the report already on disk is the old, incomplete one, so only a report this run wrote or rewrote counts.
    let clean = run_counts(redo, code, &end.error);
    let done = clean && if redo { fresh_report_exists(root, Local::now().date_naive(), &before) } else { report_exists_on(root, Local::now().date_naive()) };
    if done { return (Ok(()), end.denied); }
    let err = match wait_error { Some(e) => e, None if redo && clean => "Not done: the run ended without writing a new report, so the earlier incomplete report was not reused.".to_string(), None => friendly_error(&end.error, code) };
    (Err(err), end.denied)
}
// Whether the run itself may decide the outcome. A redo (an incomplete report of today already exists) must end cleanly on its own.
fn run_counts(redo: bool, code: Option<i32>, error: &str) -> bool { !redo || (code == Some(0) && error.is_empty()) }
// The plain reason for a failed run. Never echoes Claude Code's own text (it can hold a command or a path): only known causes get a sentence.
pub fn friendly_error(text: &str, code: Option<i32>) -> String {
    let l = text.to_lowercase();
    if l.contains("not logged in") || l.contains("/login") || l.contains("authentication") || l.contains("invalid api key") { return "Claude Code is not logged in.".into(); }
    if l.contains("budget") { return "The search stopped at its cost limit.".into(); }
    if l.contains("network") || l.contains("enotfound") || l.contains("fetch failed") || l.contains("offline") { return "No internet connection.".into(); }
    format!("No report was written (exit code {}). Press Try again to run it once more.", code.map(|c| c.to_string()).unwrap_or_else(|| "none".into()))
}
// Adds the refused tools to a failure, in plain words: the user learns what Claude Code was not allowed to do, not what it tried.
// What a finished unattended run says. An action Claude Code was not allowed to take would have needed an approval, which a scheduled
// run cannot get, so it is never skipped silently: the run is shown as not done and names the actions that did not run.
pub(crate) fn outcome(ok: bool, error: &str, denied: &[String]) -> (bool, String) {
    if !ok { return (false, with_denied(error, denied)); }
    if denied.is_empty() { return (true, String::new()); }
    (false, format!("Not done: Claude Code was not allowed to use {}, so those steps did not run. The report may be incomplete.", denied.join(", ")))
}
pub fn with_denied(error: &str, denied: &[String]) -> String {
    if denied.is_empty() { return error.to_string(); }
    format!("{error} Claude Code was not allowed to use: {}.", denied.join(", "))
}

// Writes the outcome of a run and returns what the page shows. A failed run keeps the "incomplete" mark of an earlier run of today:
// when it stopped before Sinta started (login, version, storage) it has no refused-tool list of its own, but today's report is still unfinished.
pub(crate) fn record_run(root: &Path, start: i64, ok: bool, error: &str, denied: Vec<String>) -> (bool, String) {
    let (ok, error) = outcome(ok, error, &denied);
    let prev = read_state(root);
    let same_day = |t: i64| Local.timestamp_opt(t, 0).single().zip(Local.timestamp_opt(start, 0).single()).is_some_and(|(a, b)| a.date_naive() == b.date_naive());
    let incomplete = !ok && (!denied.is_empty() || (same_day(prev.start) && !prev.ok && (prev.incomplete || !prev.denied.is_empty())));
    write_state(root, &RunState { start, end: now_ts(), ok, error: error.clone(), denied, incomplete });
    (ok, error)
}

// ---- One run at a time, across processes. The OS holds the lock (an advisory file lock): taking it is atomic, it is held until the
// run's result is saved, and it is released by the OS when the run ends, crashes or is killed, so no stale-lock guess is needed.
// The lock file itself is never deleted (deleting it would let two runs hold "the lock" on two different files).
// A launch that loses the race exits with BUSY_EXIT, so whoever started it (the page, the daily task) can tell it did not run.
pub const BUSY_EXIT: i32 = 3;
type RunResult = (Result<(), String>, Vec<String>);
#[derive(Debug)]
pub(crate) struct RunLock { _file: fs::File }
#[derive(Debug, PartialEq)]
pub(crate) enum LockError { Busy, Unavailable(String) }
impl RunLock {
    pub(crate) fn take(root: &Path) -> Result<RunLock, LockError> {
        fs::create_dir_all(settings_dir(root)).map_err(|e| LockError::Unavailable(e.to_string()))?;
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(lock_path(root)).map_err(|e| LockError::Unavailable(e.to_string()))?;
        match file.try_lock() {
            Ok(()) => Ok(RunLock { _file: file }),
            Err(fs::TryLockError::WouldBlock) => Err(LockError::Busy),
            Err(fs::TryLockError::Error(e)) => Err(LockError::Unavailable(e.to_string())),
        }
    }
}
// Whether a run holds the lock right now. Unreadable lock: an error, never "free".
fn lock_busy(root: &Path) -> Result<bool, String> {
    match RunLock::take(root) { Ok(_) => Ok(false), Err(LockError::Busy) => Ok(true), Err(LockError::Unavailable(e)) => Err(e) }
}

// The whole unattended run. Returns the exit code (BUSY_EXIT when another run holds the lock).
pub fn run_scheduled(root: &str, ack: Option<PathBuf>) -> i32 {
    run_scheduled_with(Path::new(root), ack.as_deref(), &run_attempts)
}
pub(crate) fn run_scheduled_with(root: &Path, ack: Option<&Path>, runner: &dyn Fn(&Path) -> RunResult) -> i32 {
    let start = now_ts();
    // Every outcome is written to the state file, so the page shows it the next time the app opens (the run itself has no window).
    let finish = |ok: bool, error: &str, denied: Vec<String>| {
        let (ok, error) = record_run(root, start, ok, error, denied);
        notify(&if ok { "Your Morning Report is ready.".to_string() } else { format!("Morning Report failed: {error}") });
        if ok { 0 } else { 1 }
    };
    if !root.join("02_workflow").is_dir() { return finish(false, "The Vantage folder was not found.", vec![]); }
    // The lock is held until the result is saved (the guard drops at the end of this function, after `finish`).
    let _lock = match RunLock::take(root) {
        Ok(l) => l,
        Err(LockError::Busy) => return BUSY_EXIT,   // another run is going on: it keeps the state
        Err(LockError::Unavailable(_)) => {
            // Fail closed: without the lock, nothing runs and the state of a run that may be going on is not touched.
            notify("Morning Report did not start: Vantage could not take its run lock. Check that the folder is writable.");
            return 2;
        }
    };
    // The sign for whoever started this run (the page): the lock is held, so the run is going to happen. No sign, no run.
    if let Some(a) = ack {
        if fs::write(a, "ok").is_err() { return 2; }
    }
    let (result, denied) = runner(root);
    match result { Ok(()) => finish(true, "", denied), Err(e) => finish(false, &e, denied) }
}

// Claude Code must be installed, startable and signed in before a run starts. A refusal here is final: no ten-minute waits for it.
fn preflight() -> Result<(), String> {
    let s = crate::nova::connection(crate::nova::find_claude().as_deref(), crate::nova::CHECK_LIMIT);
    match s.state.as_str() {
        "ready" | "check_failed" => Ok(()),   // a failed check is left to the run's own retries
        "missing" => Err("Claude Code is not installed.".into()),
        "not_logged_in" => Err("Claude Code is not logged in.".into()),
        "update_required" => Err(s.detail),
        _ => Err(s.detail),
    }
}

// Today's report counts as finished work only when the last run of today did not leave work undone. A valid report written while Claude Code
// was refused some actions (the state says "Not done") is incomplete: reusing it would turn the skipped work into a success.
fn report_is_final(root: &Path, today: NaiveDate) -> bool {
    if !report_exists_on(root, today) { return false; }
    let s = read_state(root);
    let from_today = Local.timestamp_opt(s.start, 0).single().is_some_and(|d| d.date_naive() == today);
    !(from_today && !s.ok && (!s.denied.is_empty() || s.incomplete))
}

// The attempts of one run. Returns the result and the tools Claude Code was refused (names only), collected over all attempts.
fn run_attempts(root: &Path) -> (Result<(), String>, Vec<String>) {
    run_attempts_with(root, Local::now().date_naive(), preflight, &mut attempt, RETRY_WAIT)
}
// `redo` is true when a report of today already exists but was left incomplete: the run itself must then end cleanly, because the old
// report on disk proves nothing about the new run.
type Attempt<'a> = dyn FnMut(&Path, bool) -> (Result<(), String>, Vec<String>) + 'a;
fn run_attempts_with(
    root: &Path, today: NaiveDate, pre: fn() -> Result<(), String>,
    att: &mut Attempt, wait: Duration,
) -> (Result<(), String>, Vec<String>) {
    if report_is_final(root, today) { return (Ok(()), vec![]); }
    let redo = report_exists_on(root, today);
    if !keywords_set(root) { return (Err("Add at least one keyword in Search settings.".into()), vec![]); }
    if let Err(e) = pre() { return (Err(e), vec![]); }
    let mut denied_all: Vec<String> = vec![];
    let mut last = String::new();
    for n in 1..=ATTEMPTS {
        let (res, denied) = att(root, redo);
        for d in denied { if !denied_all.contains(&d) { denied_all.push(d); } }
        match res {
            Ok(()) => return (Ok(()), denied_all),
            Err(e) => last = e,
        }
        // Not logged in or not installed will not fix itself in ten minutes; a network hiccup might.
        if n < ATTEMPTS && !last.contains("logged in") && !last.contains("not installed") && !last.contains("update") { std::thread::sleep(wait); } else { break; }
    }
    (Err(last), denied_all)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("vantage_sched_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }
    // Another test may be starting a process at this very moment: for the short time between its fork and exec it still shares our lock file, so a lock we just released can look held for a few milliseconds. Wait for that instead of asserting on one instant.
    fn wait_free(root: &Path) {
        let t0 = Instant::now();
        loop {
            match lock_busy(root) {
                Ok(false) => return,
                Ok(true) if t0.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(5)),
                other => panic!("the lock is not free (5 s of looking): {other:?}"),
            }
        }
    }
    // A run after a look: the look's own open file can be copied into another test's new process for a few ms, so a run that finds the lock busy is asked again (a real holder would stay).
    fn run_when_free(root: &Path, runner: &dyn Fn(&Path) -> RunResult) -> i32 {
        let t0 = Instant::now();
        loop {
            let code = run_scheduled_with(root, None, runner);
            if code != BUSY_EXIT || t0.elapsed() > Duration::from_secs(5) { return code; }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn dt(s: &str) -> NaiveDateTime { NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap() }

    // A launchd stand-in: `accepts` decides whether bootstrap succeeds; nothing real is started.
    struct FakeOs { accepts: bool, loaded: std::cell::Cell<bool>, stays_loaded: bool }
    impl TaskOs for FakeOs {
        fn bootstrap(&self, _plist: &Path) -> Result<(), String> {
            if self.accepts { self.loaded.set(true); Ok(()) } else { Err("Bootstrap failed: 5: Input/output error".into()) }
        }
        fn bootout(&self) { if !self.stays_loaded { self.loaded.set(false); } }
        fn loaded(&self) -> bool { self.loaded.get() }
    }
    fn fake(accepts: bool) -> FakeOs { FakeOs { accepts, loaded: std::cell::Cell::new(false), stays_loaded: false } }

    #[test]
    fn an_old_config_file_is_not_proof_when_launchd_refuses_the_change() {
        // Config present (the old time) + the new one is refused: the old file is put back, the new time is not run, and status says so.
        let agents = tmp("refused_agents");
        let p = agents.join(format!("{LABEL}.plist"));
        fs::write(&p, "OLD-XML").unwrap();
        let os = fake(false);
        let r = mac_install(&agents, "NEW-XML", &os);
        assert!(r.as_ref().is_err_and(|e| e.contains("The system refused the daily task")), "{r:?}");
        assert_eq!(fs::read_to_string(&p).unwrap(), "OLD-XML", "the previous schedule file must be restored");
        assert!(!os.loaded(), "launchd did not confirm any task");
        // Status: the saved time is shown, but nothing is registered or running, and the user gets a reason and a retry.
        let root = tmp("refused_root");
        let s = status_with(root.to_str().unwrap(), Some((7, 30)), os.loaded());
        assert!(!s.registered && s.next == 0, "{s:?}");
        assert_eq!(s.time, "07:30", "the chosen time is kept");
        assert!(s.can_retry && s.reason.contains("not running"), "{s:?}");
    }

    #[test]
    fn a_refused_first_schedule_leaves_no_file_behind() {
        let agents = tmp("refused_first");
        let os = fake(false);
        assert!(mac_install(&agents, "NEW-XML", &os).is_err());
        assert!(!agents.join(format!("{LABEL}.plist")).exists());
    }

    #[test]
    fn an_active_status_needs_launchd_to_confirm_the_task() {
        let agents = tmp("confirmed_agents");
        let p = agents.join(format!("{LABEL}.plist"));
        let os = fake(true);
        assert_eq!(mac_install(&agents, "NEW-XML", &os), Ok(()));
        assert_eq!(fs::read_to_string(&p).unwrap(), "NEW-XML");
        let root = tmp("confirmed_root");
        let s = status_with(root.to_str().unwrap(), Some((7, 30)), os.loaded());
        assert!(s.registered && s.next > 0 && s.reason.is_empty(), "{s:?}");
        assert!(!s.can_retry);
    }

    #[test]
    fn switching_off_needs_launchd_to_let_go_of_the_task() {
        let agents = tmp("off_agents");
        let p = agents.join(format!("{LABEL}.plist"));
        fs::write(&p, "XML").unwrap();
        let stuck = FakeOs { accepts: true, loaded: std::cell::Cell::new(true), stays_loaded: true };
        assert!(mac_remove(&agents, &stuck).is_err());
        assert!(p.exists(), "the file stays while the task still runs");
        let free = FakeOs { accepts: true, loaded: std::cell::Cell::new(true), stays_loaded: false };
        assert_eq!(mac_remove(&agents, &free), Ok(()));
        assert!(!p.exists());
    }

    #[test]
    fn a_report_that_succeeds_despite_a_refused_optional_action_shows_no_error() {
        // The run wrote its report (ok) while Claude Code was refused one optional tool: the status keeps the names, not the commands.
        let root = tmp("optional_denial");
        write_state(&root, &RunState { start: 1, end: 2, ok: true, error: String::new(), denied: vec!["WebFetch".into()], incomplete: false });
        let s = status_with(root.to_str().unwrap(), Some((7, 0)), true);
        assert!(s.last_ok && s.last_error.is_empty(), "{s:?}");
        assert_eq!(s.last_denied, vec!["WebFetch".to_string()]);
    }

    #[test]
    fn a_scheduled_run_with_a_refused_action_is_not_done_and_says_so() {
        // Refused actions would have needed an approval a scheduled run cannot give: never a silent success.
        let (ok, text) = outcome(true, "", &["Bash".to_string()]);
        assert!(!ok, "a refused action is not done");
        assert!(text.starts_with("Not done:") && text.contains("Bash") && text.contains("did not run"), "{text}");
        assert_eq!(outcome(true, "", &[]), (true, String::new()), "a clean run is done");
        let (ok, text) = outcome(false, "The search failed.", &["Bash".to_string()]);
        assert!(!ok && text.starts_with("The search failed.") && text.contains("Bash"), "{text}");
    }

    #[test]
    fn a_failed_run_names_the_refused_tools_in_plain_words() {
        let e = with_denied(&friendly_error("", Some(1)), &["Bash".into(), "WebFetch".into()]);
        assert!(e.ends_with("Claude Code was not allowed to use: Bash, WebFetch."), "{e}");
        assert!(!e.contains("rm ") && !e.contains("/Users/"), "{e}");
        assert_eq!(with_denied("X.", &[]), "X.");
    }

    #[test]
    fn times_are_parsed_strictly() {
        assert_eq!(parse_time("07:00"), Some((7, 0)));
        assert_eq!(parse_time("23:59"), Some((23, 59)));
        for bad in ["", "7:00", "24:00", "07:60", "0700", "07:0", "ab:cd", "07:00:00"] { assert_eq!(parse_time(bad), None, "{bad}"); }
    }
    #[test]
    fn launchd_plist_starts_this_program_with_the_flag_and_the_time() {
        let x = plist_xml("/Applications/Vantage.app/Contents/MacOS/vantage-app", "/Users/a/Vantage/Helmi", 7, 5, "/tmp/log");
        assert!(x.contains("<string>/Applications/Vantage.app/Contents/MacOS/vantage-app</string>"));
        assert!(x.contains(&format!("<string>{FLAG}</string>")) && x.contains("<string>/Users/a/Vantage/Helmi</string>"));
        assert!(x.contains("<key>Hour</key><integer>7</integer><key>Minute</key><integer>5</integer>"));
        assert!(x.contains(&format!("<key>Label</key><string>{LABEL}</string>")));
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn the_plist_is_accepted_by_macos() {
        let root = tmp("plutil");
        let f = root.join("t.plist");
        fs::write(&f, plist_xml("/A & B/app", "/Users/o'neil/<x>/Vantage", 7, 0, "/tmp/l")).unwrap();
        let o = Command::new("plutil").args(["-lint", &f.to_string_lossy()]).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    }
    // Touches the real launchd of this Mac (label app.vantage.morning-report), so it only runs on request:
    //   cargo test -- --ignored the_daily_task_is_registered_and_removed_on_this_mac
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn the_daily_task_is_registered_and_removed_on_this_mac() {
        let root = tmp("reg");
        fs::create_dir_all(root.join("02_workflow")).unwrap();
        let r = root.to_string_lossy().to_string();
        assert!(!sched_status(r.clone()).registered);
        let on = sched_set(r.clone(), true, "07:30".into()).unwrap();
        assert!(on.registered && on.time == "07:30" && on.next > now_ts(), "{}", on.time);
        assert!(agents_dir().join(format!("{LABEL}.plist")).is_file() && loaded());
        let moved = sched_set(r.clone(), true, "08:15".into()).unwrap();
        assert_eq!(moved.time, "08:15", "changing the time replaces the task");
        assert!(sched_set(r.clone(), true, "25:00".into()).is_err(), "a bad time is refused");
        let off = sched_set(r.clone(), false, "08:15".into()).unwrap();
        assert!(!off.registered && !agents_dir().join(format!("{LABEL}.plist")).exists() && !loaded());
    }
    // The same on Windows: the real Task Scheduler of the machine (task name VantageMorningReport). CI runs it on a Windows runner:
    //   cargo test -- --ignored the_daily_task_is_registered_and_removed_on_windows
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn the_daily_task_is_registered_and_removed_on_windows() {
        let root = tmp("regwin");
        fs::create_dir_all(root.join("02_workflow")).unwrap();
        let r = root.to_string_lossy().to_string();
        assert!(!sched_status(r.clone()).registered);
        let on = sched_set(r.clone(), true, "07:30".into()).expect("Task Scheduler accepts the task");
        assert!(on.registered && on.time == "07:30" && on.next > now_ts(), "registered={} time={}", on.registered, on.time);
        let q = run("schtasks", &["/Query", "/TN", TASK, "/XML"]).expect("the task can be queried");
        assert!(q.contains("--run-report") && q.contains("StartWhenAvailable"), "{q}");
        let moved = sched_set(r.clone(), true, "08:15".into()).unwrap();
        assert_eq!(moved.time, "08:15", "changing the time replaces the task");
        assert!(sched_set(r.clone(), true, "25:00".into()).is_err(), "a bad time is refused");
        let off = sched_set(r.clone(), false, "08:15".into()).unwrap();
        assert!(!off.registered && run("schtasks", &["/Query", "/TN", TASK]).is_err(), "the task is gone");
    }
    #[test]
    fn paths_with_special_characters_stay_valid_xml() {
        let x = plist_xml("/A & B/app", "/Users/o'neil/<x>", 7, 0, "/l");
        assert!(x.contains("/A &amp; B/app") && x.contains("o&apos;neil/&lt;x&gt;"));
        assert!(!x.contains("A & B"));
        let w = task_xml("C:\\Program Files\\Vantage\\v.exe", "C:\\Users\\a & b\\Vantage", 7, 0);
        assert!(w.contains("a &amp; b"));
    }
    #[test]
    fn the_plist_time_is_read_back_only_for_the_same_folder() {
        let x = plist_xml("/e", "/Users/a/V", 6, 45, "/l");
        assert_eq!(plist_time(&x, "/Users/a/V"), Some((6, 45)));
        assert_eq!(plist_time(&x, "/Users/b/V"), None);
        assert_eq!(plist_time("garbage", "/Users/a/V"), None);
    }
    #[test]
    fn windows_task_catches_up_after_the_pc_was_off() {
        let w = task_xml("C:\\v.exe", "C:\\Users\\a\\V", 7, 30);
        assert!(w.contains("<StartWhenAvailable>true</StartWhenAvailable>"));
        assert!(w.contains("T07:30:00") && w.contains(&format!("{FLAG} \"C:\\Users\\a\\V\"")));
    }
    #[test]
    fn next_run_is_today_before_the_time_and_tomorrow_after_it() {
        assert_eq!(next_run(dt("2026-11-09 06:00"), 7, 0), dt("2026-11-09 07:00"));
        assert_eq!(next_run(dt("2026-11-09 07:00"), 7, 0), dt("2026-11-10 07:00"));
        assert_eq!(next_run(dt("2026-11-09 23:59"), 7, 0), dt("2026-11-10 07:00"));
        assert_eq!(next_run(dt("2026-12-31 08:00"), 7, 0), dt("2027-01-01 07:00"));
    }
    #[test]
    fn the_command_line_flag_needs_a_folder() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_report_arg(&a(&["app", "--run-report", "/x/y"])), Some("/x/y".into()));
        assert_eq!(run_report_arg(&a(&["app", "--run-report"])), None);
        assert_eq!(run_report_arg(&a(&["app", "--run-report", "--other"])), None);
        assert_eq!(run_report_arg(&a(&["app"])), None);
        assert_eq!(ack_arg(&a(&["app", "--run-report", "/x", "--ack-file", "/t/a"])), Some(PathBuf::from("/t/a")));
        assert_eq!(ack_arg(&a(&["app", "--run-report", "/x"])), None);
        assert_eq!(ack_arg(&a(&["app", "--ack-file", "--run-report"])), None);
    }
    // A dummy folder with the kit's own validator copied in (the same files a user's folder gets from the kit).
    fn kit_folder(name: &str) -> PathBuf {
        let root = tmp(name);
        let scripts = root.join("--settings").join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kit/_TEMPLATE/--settings/scripts");
        for entry in fs::read_dir(kit).unwrap().flatten() {
            let p = entry.path();
            if p.extension().is_some_and(|e| e == "py") { fs::copy(&p, scripts.join(entry.file_name())).unwrap(); }
        }
        root
    }
    // The kit's own dummy sample report (run_smoke_test.SAMPLE_LAPORAN), printed by the kit's Python.
    fn kit_sample_report(root: &Path) -> String {
        let py = crate::pyfind::for_kit_scripts().expect("python for the kit scripts");
        let code = "import json,sys; sys.path.insert(0, sys.argv[1]); import run_smoke_test as r; print(json.dumps(r.SAMPLE_LAPORAN, ensure_ascii=False))";
        let out = Command::new(py).arg("-c").arg(code).arg(root.join("--settings").join("scripts")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn a_report_counts_only_when_the_kit_validator_accepts_it() {
        let root = kit_folder("rep");
        let day = NaiveDate::from_ymd_opt(2026, 11, 9).unwrap();
        assert!(!report_exists_on(&root, day));
        let d = root.join("02_workflow/Laporan_Pagi/2026-11-09");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("00_README.md"), "x").unwrap();
        assert!(!report_exists_on(&root, day), "a README alone is not a finished report");
        let report = d.join("2026-11-09_Laporan_Pagi.json");
        fs::write(&report, "{\"rekomendasi\": [").unwrap();
        assert!(!report_exists_on(&root, day), "a truncated JSON file is not a finished report");
        // the bug QA found: an empty object was counted as a finished report
        fs::write(&report, "{}").unwrap();
        assert!(!report_exists_on(&root, day), "an empty object is not a finished report");
        // missing required fields and wrong types, like the kit validator rejects
        let mut missing = serde_json::from_str::<serde_json::Value>(&kit_sample_report(&root)).unwrap();
        missing.as_object_mut().unwrap().remove("rekomendasi");
        fs::write(&report, missing.to_string()).unwrap();
        assert!(!report_exists_on(&root, day), "a report without rekomendasi is not finished");
        let mut wrong = serde_json::from_str::<serde_json::Value>(&kit_sample_report(&root)).unwrap();
        wrong["ambang_skor"] = serde_json::json!("80");
        fs::write(&report, wrong.to_string()).unwrap();
        assert!(!report_exists_on(&root, day), "a text score instead of a number is not finished");
        // the kit's valid sample is accepted, and other days are not
        // (the kit validator also wants the report's own date to be a past date that equals its folder name)
        let sample_on = |date: &str| { let mut v = serde_json::from_str::<serde_json::Value>(&kit_sample_report(&root)).unwrap(); v["tanggal"] = date.into(); v.to_string() };
        fs::write(&report, sample_on("2026-11-09")).unwrap();
        assert!(report_exists_on(&root, day), "a report the kit validator accepts is finished");
        assert!(!report_exists_on(&root, NaiveDate::from_ymd_opt(2026, 11, 10).unwrap()));
    }
    // A folder with the kit's validator, keywords set, and a valid dummy report for `day` (YYYY-MM-DD).
    fn folder_with_report(name: &str, day: &str) -> (PathBuf, NaiveDate) {
        let root = kit_folder(name);
        let d = root.join("02_workflow/Laporan_Pagi").join(day);
        fs::create_dir_all(&d).unwrap();
        let mut v = serde_json::from_str::<serde_json::Value>(&kit_sample_report(&root)).unwrap();
        v["tanggal"] = day.into();
        fs::write(d.join(format!("{day}_Laporan_Pagi.json")), v.to_string()).unwrap();
        fs::create_dir_all(settings_dir(&root)).unwrap();
        fs::write(settings_dir(&root).join("search_settings.json"), r#"{"kata_kunci":["Werkstudent"]}"#).unwrap();
        (root, NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap())
    }
    fn state_on(day: NaiveDate, ok: bool, denied: &[&str]) -> RunState {
        let t = Local.from_local_datetime(&day.and_hms_opt(7, 30, 0).unwrap()).earliest().unwrap().timestamp();
        RunState { start: t, end: t + 60, ok, error: if ok { String::new() } else { "Not done".into() }, denied: denied.iter().map(|d| d.to_string()).collect(), incomplete: false }
    }

    #[test]
    fn a_same_day_retry_never_turns_an_incomplete_report_into_success_by_reusing_it() {
        let (root, today) = folder_with_report("redo", "2026-11-09");
        // The earlier run wrote a valid report but Claude Code was refused an action: the state says "Not done".
        write_state(&root, &state_on(today, false, &["Bash"]));
        assert!(report_exists_on(&root, today) && !report_is_final(&root, today));
        // The retry must run again (not reuse the report) and must say it is a redo.
        let mut calls: Vec<bool> = vec![];
        let (r, d) = run_attempts_with(&root, today, || Ok(()), &mut |_, redo| { calls.push(redo); (Err("Not done: still refused.".into()), vec!["Bash".into()]) }, Duration::ZERO);
        assert_eq!(calls, vec![true; ATTEMPTS as usize], "every attempt is a redo");
        assert!(r.is_err() && d == vec!["Bash".to_string()], "{r:?}");
        // Skipped work resolved in the new run (no refusals): the retry ends as a success.
        let (r, d) = run_attempts_with(&root, today, || Ok(()), &mut |_, redo| { assert!(redo); (Ok(()), vec![]) }, Duration::ZERO);
        assert!(r.is_ok() && d.is_empty());
        // Refused again: the outcome stays "Not done" (the caller judges by the new run's own list).
        let (r, d) = run_attempts_with(&root, today, || Ok(()), &mut |_, _| (Ok(()), vec!["Bash".into()]), Duration::ZERO);
        assert!(r.is_ok());
        assert!(!outcome(r.is_ok(), "", &d).0);
    }

    #[test]
    fn a_redo_needs_a_clean_run_of_its_own_not_the_old_report_on_disk() {
        // attempt() decides with `clean`: exit code 0 and no error text; the report from the earlier run proves nothing.
        let clean = run_counts;
        assert!(clean(false, Some(1), "boom"), "a first run keeps the old rule: the report decides");
        assert!(!clean(true, Some(1), "") && !clean(true, None, "") && !clean(true, Some(0), "boom"));
        assert!(clean(true, Some(0), ""));
    }

    #[test]
    fn a_redo_that_exits_cleanly_without_a_new_report_does_not_count() {
        let (root, today) = folder_with_report("fresh", "2026-11-09");
        let report = root.join("02_workflow/Laporan_Pagi/2026-11-09/2026-11-09_Laporan_Pagi.json");
        let before = report_stamps(&root, today);
        // Exit 0, no error, and the old file untouched: the old report proves nothing.
        assert!(report_exists_on(&root, today) && !fresh_report_exists(&root, today, &before));
        // The run rewrites the report (file changed): it counts.
        let text = fs::read_to_string(&report).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&report).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        drop(f);
        assert!(fresh_report_exists(&root, today, &before), "a rewritten valid report is fresh");
        // A new report file (the kit's redo has its own name) counts too; an invalid new file does not.
        let before = report_stamps(&root, today);
        fs::write(root.join("02_workflow/Laporan_Pagi/2026-11-09/2026-11-09_Laporan_Pagi_run2.json"), "{}").unwrap();
        assert!(!fresh_report_exists(&root, today, &before), "a new but invalid file is not a report");
        fs::write(root.join("02_workflow/Laporan_Pagi/2026-11-09/2026-11-09_Laporan_Pagi_run2.json"), text).unwrap();
        assert!(fresh_report_exists(&root, today, &before));
    }

    #[test]
    fn a_failure_before_sinta_starts_keeps_todays_report_unfinished() {
        let (root, today) = folder_with_report("preflight", "2026-11-09");
        write_state(&root, &state_on(today, false, &["Bash"]));
        let start = read_state(&root).start + 3600;
        // The retry stops at the login check: no refused list of its own, yet today's report is still incomplete.
        let (ok, text) = record_run(&root, start, false, "Claude Code is not logged in.", vec![]);
        assert!(!ok && text == "Claude Code is not logged in.", "the newest error stays visible: {text}");
        let s = read_state(&root);
        assert!(s.incomplete && !s.ok && s.error == text, "{s:?}");
        assert!(!report_is_final(&root, today), "the next retry must not reuse the old report");
        // The next retry really runs Sinta (and the login check first), it is not satisfied by the old file.
        let asked = std::cell::Cell::new(false);
        let _ = asked;
        let mut ran = 0;
        let (r, _) = run_attempts_with(&root, today, || Ok(()), &mut |_, redo| { ran += 1; assert!(redo); (Ok(()), vec![]) }, Duration::ZERO);
        assert!(r.is_ok() && ran == 1);
        let (r, _) = run_attempts_with(&root, today, || Err("Claude Code is not logged in.".into()), &mut |_, _| panic!("must stop at the check"), Duration::ZERO);
        assert!(r.is_err(), "the check ran again and its failure is the result");
        // A clean run ends the mark; a first-ever failure without an earlier report sets none.
        let (ok, _) = record_run(&root, start + 60, true, "", vec![]);
        assert!(ok && !read_state(&root).incomplete);
        let other = tmp("preflight-none");
        record_run(&other, start, false, "Claude Code is not logged in.", vec![]);
        assert!(!read_state(&other).incomplete);
    }

    #[test]
    fn run_now_uses_the_same_lock_and_reports_what_happened() {
        let root = tmp("runnow");
        let r = root.to_string_lossy().to_string();
        let never: &dyn Fn(&str) -> Result<(), String> = &|_| panic!("must not start");
        assert_eq!(run_now_in(&r, never), SchedRunReply { started: false, reason: "Please select your Vantage folder first.".into(), can_retry: false });
        fs::create_dir_all(root.join("02_workflow")).unwrap();
        fs::create_dir_all(settings_dir(&root)).unwrap();
        let held = RunLock::take(&root).unwrap();
        assert!(status_with(&r, None, false).running, "the page sees a running run");
        assert_eq!(run_now_in(&r, never), SchedRunReply { started: false, reason: "Another run is going on.".into(), can_retry: true });
        drop(held);
        // Same fork/exec blink as in `wait_free`: ask again until the answer is no longer "busy" (a real, lasting lock would never clear).
        let t0 = Instant::now();
        let mut idle = status_with(&r, None, false);
        while idle.running && t0.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(5)); idle = status_with(&r, None, false); }
        assert!(!idle.running);
        let mut go = run_now_in(&r, &|_| Ok(()));
        while !go.started && go.reason == "Another run is going on." && t0.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(5)); go = run_now_in(&r, &|_| Ok(())); }
        assert_eq!(go, SchedRunReply { started: true, reason: String::new(), can_retry: false });
        let bad = run_now_in(&r, &|_| Err("The run could not be started on this computer.".into()));
        assert!(!bad.started && bad.can_retry && !bad.reason.is_empty());
    }

    #[test]
    fn two_launches_at_the_same_time_run_once_and_leave_one_consistent_state() {
        let (root, _) = folder_with_report("race", "2026-11-09");
        fs::create_dir_all(root.join("02_workflow")).unwrap();
        let runs = std::sync::atomic::AtomicU32::new(0);
        let gate = std::sync::Barrier::new(2);
        let runner = |_: &Path| { runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst); std::thread::sleep(Duration::from_millis(400)); (Ok(()), vec![]) };
        let codes: Vec<i32> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..2).map(|_| s.spawn(|| { gate.wait(); run_scheduled_with(&root, None, &runner) })).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1, "only one run may start: {codes:?}");
        let mut sorted = codes.clone(); sorted.sort();
        assert_eq!(sorted, vec![0, BUSY_EXIT], "the winner succeeds, the loser says it did not run: {codes:?}");
        let st = read_state(&root);
        assert!(st.ok && st.error.is_empty() && st.end >= st.start, "the loser must not touch the state: {st:?}");
        // The lock is free again once the result is saved, and a later run works.
        wait_free(&root);
        assert_eq!(run_when_free(&root, &|_| (Err("later".into()), vec![])), 1);
        assert_eq!(read_state(&root).error, "later");
    }

    #[test]
    fn the_lock_is_held_until_the_result_is_saved_and_fails_closed() {
        let (root, _) = folder_with_report("lockhold", "2026-11-09");
        // While the runner works, the lock is held; the state of that run is already written when the lock is free again.
        let r = run_scheduled_with(&root, None, &|root| { assert!(lock_busy(root).unwrap(), "held during the run"); (Ok(()), vec![]) });
        assert_eq!(r, 0);
        assert!(read_state(&root).ok, "the state is saved by the time the run returns");
        wait_free(&root);   // released after the state is saved
        // A panicking run still releases the lock (a crash or kill is released by the OS).
        let _ = std::panic::catch_unwind(|| run_when_free(&root, &|_| panic!("boom")));
        wait_free(&root);
        // The lock cannot be opened: nothing runs and the state is left alone.
        let before = read_state(&root);
        fs::remove_file(lock_path(&root)).unwrap();
        fs::create_dir(lock_path(&root)).unwrap();
        assert_eq!(run_scheduled_with(&root, None, &|_| panic!("must not run without the lock")), 2);
        assert_eq!(read_state(&root), before);
        assert!(lock_busy(&root).is_err(), "an unreadable lock is never taken for free");
    }

    // A stand-in for the new run: a shell command that may write the ack file, exit, die by signal or hang.
    fn fake_run(script: &str) -> std::process::Child {
        #[cfg(unix)] { Command::new("sh").arg("-c").arg(script).spawn().unwrap() }
        #[cfg(windows)] { Command::new("cmd").args(["/C", script]).spawn().unwrap() }
    }
    #[cfg(unix)]
    #[test]
    fn the_page_is_told_started_only_after_the_new_run_confirms_it_holds_the_lock() {
        let dir = tmp("ack");
        let ack = dir.join("ack");
        let w = Duration::from_secs(10);
        let ack_s = ack.to_string_lossy().to_string();
        let _ = fs::remove_file(&ack);
        // Confirmed, then still working or already done: started.
        assert_eq!(handshake(&mut fake_run(&format!("echo ok > '{ack_s}'; sleep 1")), &ack, w), Ok(()));
        let _ = fs::remove_file(&ack);
        assert_eq!(handshake(&mut fake_run(&format!("echo ok > '{ack_s}'")), &ack, w), Ok(()));
        let _ = fs::remove_file(&ack);
        // Lost the race, lock trouble, plain exit, crash by signal: never started.
        assert_eq!(handshake(&mut fake_run(&format!("exit {BUSY_EXIT}")), &ack, w), Err("Another run is going on.".to_string()));
        assert!(handshake(&mut fake_run("exit 2"), &ack, w).unwrap_err().contains("run lock"));
        assert!(handshake(&mut fake_run("exit 0"), &ack, w).unwrap_err().contains("stopped before it started"), "exit 0 without the sign is not a start");
        assert!(handshake(&mut fake_run("exit 1"), &ack, w).unwrap_err().contains("stopped before it started"));
        assert!(handshake(&mut fake_run("kill -9 $$"), &ack, w).unwrap_err().contains("stopped before it started"), "a run killed by a signal has no exit code");
    }
    #[cfg(unix)]
    #[test]
    fn a_run_that_is_slow_to_confirm_is_stopped_so_it_cannot_start_later() {
        let dir = tmp("ack-slow");
        let ack = dir.join("ack");
        // It would confirm after 5 seconds; the deadline is 300 ms: not started, and the process is gone (it cannot confirm or run later).
        let mut c = fake_run(&format!("sleep 5; echo ok > '{}'", ack.to_string_lossy()));
        let t0 = Instant::now();
        let e = handshake(&mut c, &ack, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("did not start in time"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(3));
        assert!(c.try_wait().unwrap().is_some(), "the unconfirmed run was stopped");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!ack.exists(), "a stopped run never confirms later");
    }

    // A real second process: the test program itself, started again with this one test selected and the folder in the environment.
    #[test]
    fn child_probe_for_the_cross_process_test() {
        let Some(root) = std::env::var_os("VANTAGE_SCHED_PROBE_ROOT") else { return };
        let ack = std::env::var_os("VANTAGE_SCHED_PROBE_ACK").map(PathBuf::from);
        let code = run_scheduled_with(Path::new(&root), ack.as_deref(), &|root| {
            use std::io::Write;
            let mut f = fs::OpenOptions::new().create(true).append(true).open(root.join("probe_runs.log")).unwrap();
            writeln!(f, "run {}", std::process::id()).unwrap();
            std::thread::sleep(Duration::from_millis(1500));
            (Ok(()), vec![])
        });
        std::process::exit(code);
    }
    #[test]
    fn two_real_processes_started_together_run_once_and_the_page_hears_the_truth() {
        let (root, _) = folder_with_report("xproc", "2026-11-09");
        let exe = std::env::current_exe().unwrap();
        let start = |n: u32| {
            let ack = root.join(format!("ack{n}"));
            let child = Command::new(&exe).args(["--exact", "sched::tests::child_probe_for_the_cross_process_test", "--nocapture", "--test-threads=1"])
                .env("VANTAGE_SCHED_PROBE_ROOT", &root).env("VANTAGE_SCHED_PROBE_ACK", &ack)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            (child, ack)
        };
        let (mut a, ack_a) = start(1);
        let (mut b, ack_b) = start(2);
        let (ra, rb) = std::thread::scope(|s| {
            let ha = s.spawn(|| handshake(&mut a, &ack_a, Duration::from_secs(60)));
            let hb = s.spawn(|| handshake(&mut b, &ack_b, Duration::from_secs(60)));
            (ha.join().unwrap(), hb.join().unwrap())
        });
        let mut verdicts = vec![ra.is_ok(), rb.is_ok()]; verdicts.sort();
        assert_eq!(verdicts, vec![false, true], "exactly one is told started: {ra:?} {rb:?}");
        let loser = if ra.is_err() { ra } else { rb };
        assert_eq!(loser, Err("Another run is going on.".to_string()));
        let _ = a.wait(); let _ = b.wait();
        let log = fs::read_to_string(root.join("probe_runs.log")).unwrap();
        assert_eq!(log.lines().count(), 1, "only one process ran: {log}");
        let st = read_state(&root);
        assert!(st.ok && st.error.is_empty(), "one consistent final state: {st:?}");
        // Looked at from a fresh, single-threaded process. A probe made in this test process is not a clean look: every other test that starts a
        // process in the meantime copies our open files into it until its exec finishes (a few ms, longer when the computer is busy), and a
        // copy of a probe's handle keeps the lock looking held. The new process has no such neighbours; only a real holder can make it busy.
        let free = Command::new(&exe).args(["--exact", "sched::tests::child_probe_lock_is_free", "--nocapture", "--test-threads=1"])
            .env("VANTAGE_SCHED_PROBE_CHECK", &root).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
        assert_eq!(free.code(), Some(0), "the lock is free at the end (10 = still held by a process, 11 = unreadable)");
    }
    // The clean look: exit 0 when the lock can be taken, 10 when someone holds it, 11 when it cannot be read.
    #[test]
    fn child_probe_lock_is_free() {
        let Some(root) = std::env::var_os("VANTAGE_SCHED_PROBE_CHECK") else { return };
        std::process::exit(match lock_busy(Path::new(&root)) { Ok(false) => 0, Ok(true) => 10, Err(_) => 11 });
    }

    #[test]
    fn the_clean_look_sees_a_real_holder_and_a_released_lock() {
        let (root, _) = folder_with_report("clean-look", "2026-11-09");
        let exe = std::env::current_exe().unwrap();
        let look = || Command::new(&exe).args(["--exact", "sched::tests::child_probe_lock_is_free", "--nocapture", "--test-threads=1"])
            .env("VANTAGE_SCHED_PROBE_CHECK", &root).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap().code();
        let held = RunLock::take(&root).unwrap();
        assert_eq!(look(), Some(10), "a held lock is seen as held");
        drop(held);
        assert_eq!(look(), Some(0), "a released lock is seen as free");
    }

    #[test]
    fn normal_same_day_reuse_is_kept() {
        let (root, today) = folder_with_report("reuse", "2026-11-09");
        let boom: &mut Attempt = &mut |_, _| panic!("no run may start");
        // No state at all (a manual run), a clean state, and a state from another day all reuse the valid report.
        assert!(run_attempts_with(&root, today, || Err("must not be asked".into()), boom, Duration::ZERO).0.is_ok());
        write_state(&root, &state_on(today, true, &[]));
        assert!(run_attempts_with(&root, today, || Err("must not be asked".into()), boom, Duration::ZERO).0.is_ok());
        write_state(&root, &state_on(today.pred_opt().unwrap(), false, &["Bash"]));
        assert!(report_is_final(&root, today), "an incomplete run of yesterday says nothing about today's report");
        // A failed run without refused actions and a valid report on disk (written by hand): reused, as before.
        write_state(&root, &state_on(today, false, &[]));
        assert!(report_is_final(&root, today));
    }

    #[test]
    fn without_the_kit_validator_no_report_counts() {
        let root = tmp("rep-noscript");
        let d = root.join("02_workflow/Laporan_Pagi/2026-11-09");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("2026-11-09_Laporan_Pagi.json"), "{}").unwrap();
        assert!(!report_exists_on(&root, NaiveDate::from_ymd_opt(2026, 11, 9).unwrap()));
    }
    #[test]
    fn keywords_are_required_before_a_run() {
        let root = tmp("kw");
        assert!(!keywords_set(&root));
        let s = settings_dir(&root);
        fs::create_dir_all(&s).unwrap();
        fs::write(s.join("search_settings.json"), r#"{"kata_kunci":[" "]}"#).unwrap();
        assert!(!keywords_set(&root));
        fs::write(s.join("search_settings.json"), r#"{"kata_kunci":["Werkstudent SAP"]}"#).unwrap();
        assert!(keywords_set(&root));
    }
    #[test]
    fn the_run_state_survives_and_defaults_to_nothing() {
        let root = tmp("state");
        assert_eq!(read_state(&root), RunState::default());
        let s = RunState { start: 10, end: 20, ok: false, error: "Claude Code is not logged in.".into(), denied: vec!["WebFetch".into()], incomplete: false };
        write_state(&root, &s);
        assert_eq!(read_state(&root), s);
    }
    #[test]
    fn failures_get_a_plain_reason() {
        assert_eq!(friendly_error("Not logged in · Please run /login", Some(1)), "Claude Code is not logged in.");
        assert_eq!(friendly_error("Reached the maximum budget", Some(1)), "The search stopped at its cost limit.");
        assert_eq!(friendly_error("fetch failed ENOTFOUND", Some(1)), "No internet connection.");
        assert!(friendly_error("", Some(2)).contains("exit code 2"));
        assert!(friendly_error(&"x".repeat(500), None).len() <= 160);
    }
    #[test]
    fn the_scheduled_request_is_the_one_of_the_find_jobs_button() {
        // One wording for both: the button (ui/i18n.js) and the unattended run.
        assert!(include_str!("../../ui/i18n.js").contains(PROMPT), "ui/i18n.js `runreport` (en) must say the same as PROMPT in sched.rs");
    }
    #[test]
    fn a_run_that_is_still_working_is_never_taken_for_a_dead_one() {
        // The Windows time limit must outlast the worst case: every attempt runs to its limit and waits before the next.
        let worst = RUN_LIMIT * ATTEMPTS + RETRY_WAIT * (ATTEMPTS - 1);
        let w = task_xml("C:\\v.exe", "C:\\V", 7, 0);
        let hours: u64 = w.split("<ExecutionTimeLimit>PT").nth(1).and_then(|s| s.split('H').next()).and_then(|h| h.parse().ok()).expect("a limit in hours");
        assert!(Duration::from_secs(hours * 3600) > worst, "Windows would stop the task after {hours} h");
    }
    #[test]
    fn the_windows_task_names_its_principal() {
        // Actions Context="Author" refers to a principal with that id; the exported form of every Task Scheduler task has both.
        let w = task_xml("C:\\v.exe", "C:\\V", 7, 0);
        assert!(w.contains("<Principal id=\"Author\">") && w.contains("Context=\"Author\""));
        assert!(w.contains("<LogonType>InteractiveToken</LogonType>"));
    }
    #[test]
    fn the_unattended_note_names_the_script_folder_and_the_two_limits() {
        let n = note(Path::new("/x/pkg"), Path::new("/x/pkg/Helmi 1"));
        assert!(n.contains("limited to the kit's own scripts") && !n.contains("full shell") && n.contains("Never use sudo") && n.contains("python3 ./Helmi 1/--settings/scripts/<name>.py"), "{n}");
    }
    #[test]
    fn the_unattended_note_preserves_literal_braces_in_the_profile_path() {
        let n = note(Path::new("/x/pkg"), Path::new("/x/pkg/Dummy {SP} {ROOT}"));
        assert!(n.contains("exactly `/x/pkg/Dummy {SP} {ROOT}`"), "{n}");
        assert!(n.contains("python3 ./Dummy {SP} {ROOT}/--settings/scripts/<name>.py"), "{n}");
    }
    #[test]
    fn the_unattended_note_never_installs_and_chat_rules_need_a_clear_yes() {
        let n = note(Path::new("/x/pkg"), Path::new("/x/pkg/Helmi 1"));
        assert!(n.contains("never install a package"), "{n}");
        assert!(n.contains("exactly `/x/pkg/Helmi 1`"), "{n}");
        assert!(!n.contains("install the packages"), "{n}");
        let w = crate::nova::WORK_RULES;
        assert!(w.contains("clear yes for that exact item") && w.contains("diagnose first") && w.contains("declines an install"), "{w}");
        assert!(!w.contains("install the packages") && !w.contains("freely"), "{w}");
        assert!(w.contains("Never use sudo"), "{w}");
    }
}
