use serde::Serialize;
use serde_json::{json, Value};
use std::{
    io,
    path::{Path, PathBuf},
    process::{Child, Command, Output},
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Provider {
    Claude,
    Codex,
}

impl Provider {
    pub(crate) fn for_folder(root: &str) -> Self {
        match crate::prefs_get(root.to_string())["ai_provider"].as_str() {
            Some("codex") => Self::Codex,
            _ => Self::Claude,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex CLI",
        }
    }

    pub(crate) fn shell_instructions(self) -> &'static str {
        match self {
            Self::Claude => "You have a full shell: run Python, install the packages a script needs, convert files and chain commands freely. You may read files elsewhere on this computer when the user points to them.",
            Self::Codex => "Use the shell to run Python and convert files within your workspace permissions. Report any required action the sandbox did not allow.",
        }
    }

    pub(crate) fn stop(self, child: &mut Child) -> io::Result<()> {
        // npm may launch Codex through a wrapper. Stop the subprocesses as well as the wrapper.
        if self == Self::Codex {
            #[cfg(unix)]
            let stopped = Command::new("/bin/kill")
                .args(["-KILL", "--", &format!("-{}", child.id())])
                .output()
                .is_ok_and(|output| output.status.success());
            #[cfg(windows)]
            let stopped = std::env::var_os("SystemRoot").is_some_and(|system_root| {
                crate::quiet(&mut Command::new(
                    PathBuf::from(system_root).join("System32/taskkill.exe"),
                ))
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .output()
                .is_ok_and(|output| output.status.success())
            });
            #[cfg(not(any(unix, windows)))]
            let stopped = false;
            if stopped {
                return Ok(());
            }
        }
        child.kill()
    }

    pub(crate) fn find(self) -> Result<PathBuf, String> {
        match self {
            Self::Claude => crate::nova::find_claude(),
            Self::Codex => find_codex(),
        }
        .ok_or_else(|| format!("{} is not installed yet.", self.name()))
    }
}

fn find_codex() -> Option<PathBuf> {
    let home = crate::nova::home();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&crate::nova::path_env()).collect();
    if cfg!(windows) {
        if let Some(app_data) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(app_data).join("npm"));
        }
        if let Some(local_data) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local_data).join("Microsoft/WinGet/Links"));
        }
    } else {
        dirs.push(home.join(".codex/bin"));
    }
    let names: &[&str] = if cfg!(windows) {
        &["codex.exe", "codex.cmd"]
    } else {
        &["codex"]
    };
    for dir in dirs.into_iter().filter(|dir| dir.is_absolute()) {
        if let Some(bin) = names
            .iter()
            .map(|name| dir.join(name))
            .find(|bin| bin.is_file())
        {
            return Some(bin);
        }
    }
    if cfg!(target_os = "macos") {
        let output = Command::new("/bin/zsh")
            .args(["-lc", "command -v codex"])
            .output()
            .ok()?;
        let path = PathBuf::from(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .last()?
                .trim(),
        );
        if path.is_absolute() && path.is_file() {
            return Some(path);
        }
    }
    None
}

pub(crate) fn codex_cmd(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    let app_path = crate::nova::path_env();
    let dirs = bin
        .parent()
        .into_iter()
        .map(Path::to_path_buf)
        .chain(std::env::split_paths(&app_path));
    if let Ok(path) = std::env::join_paths(dirs) {
        cmd.env("PATH", path);
    }
    crate::quiet(&mut cmd);
    cmd
}

pub(crate) fn codex_auth_status(output: &Output) -> (bool, &'static str) {
    let status = format!(
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let method = if !output.status.success() {
        ""
    } else if status.contains("ChatGPT") {
        "chatgpt"
    } else {
        "codex"
    };
    (output.status.success(), method)
}

pub(crate) fn codex_run(bin: &Path, root: &Path, session: &str, images: &[PathBuf]) -> Command {
    let mut cmd = codex_cmd(bin);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.current_dir(root).args([
        "exec",
        "--json",
        "--skip-git-repo-check",
        "-c",
        "sandbox_mode=\"workspace-write\"",
        "-c",
        "approval_policy=\"never\"",
        "-c",
        "web_search=\"live\"",
        "-c",
        "sandbox_workspace_write.network_access=true",
    ]);
    if !session.is_empty() {
        cmd.args(["resume", session]);
    }
    for image in images {
        cmd.arg("--image").arg(image);
    }
    cmd.arg("-");
    cmd
}

pub(crate) fn codex_prompt(note: &str, agent: &str, text: &str) -> String {
    let role = if agent.is_empty() { "nova" } else { agent };
    format!(
        "You are running inside Vantage with OpenAI Codex. Your current role is {role}. Read ./--settings/agents/{role}.md for its responsibilities. \
        Read the Vantage folder's CLAUDE.md when you need its workspace instructions or the user's profile. That file is part of the shared kit. \
        Use Codex's file and shell tools wherever the kit names Claude's Read, Write, Edit, Glob, Grep or Bash tools. Use live web search to find jobs and verify sources. \
        Wherever a Vantage procedure calls Task or Agent for a teammate, use a Codex subagent and tell it which ./--settings/agents/<role>.md to read, \
        which SOP applies, and the task and inputs. Tell it to follow that role's read/write rules and wait for its result before reporting it. \
        Use the Vantage folder as your working directory. Work within the available sandbox and report any required action it did not allow.\n\n{note}\n\nUser request:\n{text}"
    )
}

// Codex reports completed items and per-turn usage. Keep them distinct from Claude's deltas and session totals.
pub(crate) fn codex_event(event: &Value) -> Option<Value> {
    let item = &event["item"];
    match event["type"].as_str()? {
        "thread.started" => Some(json!({"type":"codex_session", "id":event["thread_id"]})),
        "item.completed" if item["type"] == "agent_message" => {
            Some(json!({"type":"codex_message", "text":item["text"]}))
        }
        "item.started" if item["type"] == "command_execution" || item["type"] == "web_search" => {
            Some(json!({"type":"codex_activity", "activity":item["type"]}))
        }
        "turn.completed" => Some(json!({"type":"codex_usage", "usage":event["usage"]})),
        // An `error` event can be a transient reconnect. `turn.failed` marks the final failure.
        "turn.failed" => Some(json!({"type":"codex_failure", "message":event["error"]["message"]})),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_only_forwards_chat_events_and_counts_usage_per_turn() {
        assert_eq!(
            codex_event(&json!({"type":"thread.started", "thread_id":"id"})),
            Some(json!({"type":"codex_session", "id":"id"}))
        );
        assert_eq!(
            codex_event(
                &json!({"type":"item.completed", "item":{"type":"agent_message", "text":"Done"}})
            ),
            Some(json!({"type":"codex_message", "text":"Done"}))
        );
        assert_eq!(
            codex_event(
                &json!({"type":"turn.completed", "usage":{"input_tokens":20, "cached_input_tokens":4, "output_tokens":6}})
            ),
            Some(
                json!({"type":"codex_usage", "usage":{"input_tokens":20, "cached_input_tokens":4, "output_tokens":6}})
            )
        );
        assert!(codex_event(
            &json!({"type":"item.completed", "item":{"type":"reasoning", "text":"internal"}})
        )
        .is_none());
        assert!(codex_event(&json!({"type":"error", "message":"Reconnecting"})).is_none());
    }

    #[test]
    fn codex_resumes_an_explicit_session_and_receives_the_prompt_on_stdin() {
        let cmd = codex_run(
            Path::new("codex"),
            Path::new("."),
            "a-session-id",
            &[PathBuf::from("my image.png")],
        );
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(
            &args[args.len() - 5..],
            ["resume", "a-session-id", "--image", "my image.png", "-"]
        );
        assert!(args.contains(&"sandbox_mode=\"workspace-write\"".into()));
        assert!(codex_prompt("instructions", "raka", "user text")
            .contains("./--settings/agents/raka.md"));
    }
}
