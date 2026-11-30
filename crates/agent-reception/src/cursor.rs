//! Cursor 命令行当后台回复的宿主（`specs/background-reply-hosts/design.md`）。
//!
//! 只读靠它自己的权限规则：给这一轮单独一个配置目录（`CURSOR_CONFIG_DIR`），禁止写文件、跑命令、
//! 调 MCP、取网页。它的 `--mode ask` 挡不住写（工具清单里照样有写文件，实测真写进去了），只当提示上的一层。
use crate::{HostBinding, HostReply, ReceptionFailure as Failure, ReceptionResult as Result};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use tokio::process::Command;

/// 这一轮禁掉的动作。禁止规则压过项目里（`.cursor/cli.json`）的允许规则。
pub(crate) const DENIED: [&str; 4] = ["Write(**)", "Shell(*)", "Mcp(*:*)", "WebFetch(*)"];

/// Windows 上装成 `cursor-agent\agent.cmd`，经 PowerShell 起 `versions\<版本>\node.exe index.js`。
/// 经 `cmd` 传的多行参数会在换行处截断，所以直接起那个 `node.exe`。
const NODE: &str = if cfg!(windows) { "node.exe" } else { "node" };

pub(crate) fn command(binding: &HostBinding, data_root: &Path) -> Result<Command> {
    let chats = user_chats(|name| std::env::var_os(name))
        .ok_or_else(|| Failure::local("receiver.host_config_failed"))?;
    command_with(binding, data_root, &chats)
}

fn command_with(binding: &HostBinding, data_root: &Path, chats: &Path) -> Result<Command> {
    let config = write_config(data_root, &binding.task_id, chats)?;
    let (program, leading) = launcher(&binding.executable)?;
    let mut command = Command::new(program);
    command
        .args(leading)
        // 提示从标准输入读：没给提示参数时它读标准输入，一批消息再长也放得下。
        .args(["--print", "--output-format", "json", "--mode", "ask"])
        // 单独的配置目录里没有用户信任过的工作区，不带它就停在“要不要信任这个目录”。登记的工作区就是
        // 用户自己的 Cursor 任务在用的那个。
        .arg("--trust")
        .args(["--resume", &binding.task_id])
        .env("CURSOR_CONFIG_DIR", config)
        .env("NO_COLOR", "1")
        .current_dir(&binding.workspace);
    Ok(command)
}

/// 这一轮用的配置目录：每个任务一个，每次跑之前重写规则（Cursor 会往里补它自己的默认项）。
/// 登录不在这个文件里，换了目录照样是登录着的。
///
/// 对话却在配置目录里（`<配置目录>/chats/<工作区的摘要>/<对话号>`），换了目录就接不上用户的对话：
/// 它不报错，拿同一个对话号另起一个空的，回的话没有前面的上下文。所以这里的 `chats` 指到用户自己的
/// 对话库（Windows 上是目录联接，别处是符号链接），这一轮写进去的就在用户的对话里；规则照旧是我们的。
fn write_config(data_root: &Path, task_id: &str, chats: &Path) -> Result<PathBuf> {
    let failed = || Failure::local("receiver.host_config_failed");
    let directory = data_root
        .join("receivers")
        .join("hosts")
        .join("cursor")
        .join(task_id);
    if !chat_exists(chats, task_id) {
        return Err(Failure::local("receiver.host_task_missing"));
    }
    crate::create_private_directories(&directory).map_err(|_| failed())?;
    link_chats(&directory, chats).map_err(|_| failed())?;
    let config = json!({
        "version": 1,
        "permissions": {"allow": [], "deny": DENIED},
        "approvalMode": "allowlist",
    });
    std::fs::write(directory.join("cli-config.json"), config.to_string()).map_err(|_| failed())?;
    Ok(directory)
}

/// 用户自己的对话库，照 Cursor 找配置目录的规矩（`cursor-config` 的 `paths.js`）：
/// `CURSOR_CONFIG_DIR`，没有就 `XDG_CONFIG_HOME/cursor`，再没有就家目录下的 `.cursor`。
fn user_chats(variable: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set =
        |name: &str| variable(name).filter(|value| !value.to_string_lossy().trim().is_empty());
    let config = if let Some(directory) = set("CURSOR_CONFIG_DIR") {
        PathBuf::from(directory)
    } else if let Some(directory) = set("XDG_CONFIG_HOME") {
        PathBuf::from(directory).join("cursor")
    } else {
        PathBuf::from(set(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?).join(".cursor")
    };
    Some(config.join("chats"))
}

/// 登记的对话在不在用户的对话库里。不在就别起：它会拿这个对话号另起一个空的。
fn chat_exists(chats: &Path, task_id: &str) -> bool {
    std::fs::read_dir(chats).is_ok_and(|workspaces| {
        workspaces
            .filter_map(std::result::Result::ok)
            .any(|workspace| workspace.path().join(task_id).is_dir())
    })
}

fn link_chats(config: &Path, chats: &Path) -> std::io::Result<()> {
    let link = config.join("chats");
    match std::fs::symlink_metadata(&link) {
        // 联接在 Rust 里也算符号链接。
        Ok(metadata) if metadata.file_type().is_symlink() => {
            if same_directory(&link, chats) {
                return Ok(());
            }
            remove_link(&link)?;
        }
        // 真的目录是以前没有这条链接时另起的对话，挪开留着，不删。
        Ok(_) => {
            let seconds = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            std::fs::rename(&link, config.join(format!("chats-{seconds}.old")))?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    create_link(chats, &link)?;
    if same_directory(&link, chats) {
        Ok(())
    } else {
        Err(std::io::Error::other("the chats link points elsewhere"))
    }
}

fn same_directory(link: &Path, target: &Path) -> bool {
    match (std::fs::canonicalize(link), std::fs::canonicalize(target)) {
        (Ok(link), Ok(target)) => link == target,
        _ => false,
    }
}

#[cfg(windows)]
fn remove_link(link: &Path) -> std::io::Result<()> {
    // 删联接本身，不碰它指着的目录。
    std::fs::remove_dir(link)
}

#[cfg(not(windows))]
fn remove_link(link: &Path) -> std::io::Result<()> {
    std::fs::remove_file(link)
}

/// 目录联接不要管理员、也不要开发者模式（符号链接要）。标准库建不了联接，交给 `mklink /J`。
#[cfg(windows)]
fn create_link(target: &Path, link: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let (Some(target), Some(link)) = (target.to_str(), link.to_str()) else {
        return Err(std::io::Error::other("path is not Unicode"));
    };
    // `cmd` 在引号里也展开 `%名字%`，带 `%` 的路径不交给它。
    if target.contains('%') || link.contains('%') {
        return Err(std::io::Error::other("path contains %"));
    }
    let status = std::process::Command::new("cmd.exe")
        .raw_arg(format!("/d /c mklink /J \"{link}\" \"{target}\""))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("mklink failed"))
    }
}

#[cfg(not(windows))]
fn create_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// 真正要起的程序和它前面的参数。登记的是 `versions\<版本>\node.exe` 时，自动更新会换版本目录，
/// 所以每次照目录名挑最新的一份（和它自己的启动脚本一样），旁边的 `index.js` 当第一个参数。
pub(crate) fn launcher(executable: &Path) -> Result<(PathBuf, Vec<OsString>)> {
    let invalid = || Failure::validation("receiver.executable_invalid");
    if executable.file_name().and_then(|name| name.to_str()) != Some(NODE) {
        if executable.is_file() {
            return Ok((executable.to_path_buf(), Vec::new()));
        }
        return Err(invalid());
    }
    let versions = executable
        .parent()
        .and_then(Path::parent)
        .ok_or_else(invalid)?;
    let newest = std::fs::read_dir(versions)
        .map_err(|_| invalid())?
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let key = version_key(&name)?;
            let directory = entry.path();
            (directory.join(NODE).is_file() && directory.join("index.js").is_file())
                .then_some((key, directory))
        })
        .max_by_key(|(key, _)| *key)
        .map(|(_, directory)| directory)
        .ok_or_else(invalid)?;
    Ok((
        newest.join(NODE),
        vec![newest.join("index.js").into_os_string()],
    ))
}

/// 版本目录名 `2026.11.22-e9042b2`，或者带构建时间的 `2026.11.22-08-30-05-e9042b2`。
fn version_key(name: &str) -> Option<(u32, u32, u32, u32, u32, u32)> {
    let mut parts = name.split('-');
    let mut date = parts
        .next()?
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    if date.next().is_some() {
        return None;
    }
    let rest: Vec<&str> = parts.collect();
    let numbers: Vec<u32> = rest
        .iter()
        .take(3)
        .map_while(|part| (part.len() == 2).then(|| part.parse().ok()).flatten())
        .collect();
    let (hour, minute, second) = match (numbers.as_slice(), rest.len()) {
        ([hour, minute, second], 4) => (*hour, *minute, *second),
        (_, 1) => (0, 0, 0),
        _ => return None,
    };
    let commit = rest.last()?;
    if commit.is_empty() || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some((year, month, day, hour, minute, second))
}

/// `--output-format json` 只出一行：`type` 是 `result`，`session_id` 是对话号。
pub(crate) fn confirm_turn(stdout: &[u8], expected_task: &str) -> Result<HostReply> {
    let text =
        std::str::from_utf8(stdout).map_err(|_| Failure::local("receiver.host_output_invalid"))?;
    let mut reply = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let event: Value = serde_json::from_str(line)
            .map_err(|_| Failure::local("receiver.host_output_invalid"))?;
        if event.get("session_id").and_then(Value::as_str) != Some(expected_task) {
            return Err(Failure::local("receiver.host_task_mismatch"));
        }
        if event.get("type").and_then(Value::as_str) != Some("result") {
            return Err(Failure::local("receiver.host_output_invalid"));
        }
        if event.get("subtype").and_then(Value::as_str) != Some("success")
            || event.get("is_error").and_then(Value::as_bool) != Some(false)
            || reply.is_some()
        {
            return Err(Failure::local("receiver.host_turn_failed"));
        }
        reply = Some(
            event
                .get("result")
                .and_then(Value::as_str)
                .ok_or_else(|| Failure::local("receiver.host_reply_missing"))?
                .to_owned(),
        );
    }
    HostReply::parse(&reply.ok_or_else(|| Failure::local("receiver.host_completion_missing"))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(executable: PathBuf) -> HostBinding {
        HostBinding {
            host_type: agent_room_bridge_ipc::IpcReceptionHost::Cursor,
            task_id: "b4761853-bb75-400c-bf7a-f90c5957dea1".into(),
            executable,
            mcp_executable: std::env::current_exe().unwrap(),
            workspace: std::env::current_dir().unwrap(),
        }
    }

    #[test]
    fn 只认这个对话的成功结果() {
        let task = "b4761853-bb75-400c-bf7a-f90c5957dea1";
        let ok = json!({"type":"result","subtype":"success","is_error":false,"result":"{\"body\":\"hello\"}","session_id":task});
        assert_eq!(
            confirm_turn(ok.to_string().as_bytes(), task)
                .unwrap()
                .body(),
            "hello"
        );
        // 2026-11-29 实测它把 JSON 包在代码块里交回过，照现在的规矩认。
        let mut fenced = ok.clone();
        fenced["result"] = json!("```json\n{\"body\": \"hi\"}\n```");
        assert_eq!(
            confirm_turn(fenced.to_string().as_bytes(), task)
                .unwrap()
                .body(),
            "hi"
        );
        let other = ok
            .to_string()
            .replace(task, "d1290165-4367-46e9-8193-e5cc133e9a28");
        assert_eq!(
            confirm_turn(other.as_bytes(), task).unwrap_err().code,
            "receiver.host_task_mismatch"
        );
        let mut failed = ok.clone();
        failed["is_error"] = json!(true);
        assert!(confirm_turn(failed.to_string().as_bytes(), task).is_err());
        let mut plain = ok.clone();
        plain["result"] = json!("I could not do that.");
        assert!(confirm_turn(plain.to_string().as_bytes(), task).is_err());
        assert!(confirm_turn(b"", task).is_err());
        assert!(confirm_turn(format!("{ok}\n{ok}").as_bytes(), task).is_err());
        assert!(confirm_turn(b"Workspace Trust Required", task).is_err());
    }

    #[test]
    fn 版本目录按日期和构建时间排() {
        assert_eq!(
            version_key("2026.11.22-e9042b2"),
            Some((2026, 11, 22, 0, 0, 0))
        );
        assert_eq!(
            version_key("2026.11.22-08-30-05-e9042b2"),
            Some((2026, 11, 22, 8, 30, 5))
        );
        assert!(version_key("2026.11.9-e9042b2") < version_key("2026.11.22-e9042b2"));
        assert_eq!(version_key("promote-staged.cmd"), None);
        assert_eq!(version_key("2026.11.22"), None);
        assert_eq!(version_key("2026.11.22-zz"), None);
    }

    #[test]
    fn 登记的版本目录换了也照最新的一份起() {
        let root = tempfile::tempdir().unwrap();
        let versions = root.path().join("versions");
        for version in [
            "2026.11.9-aaaaaaa",
            "2026.11.22-e9042b2",
            "2026.12.1-bbbbbbb",
        ] {
            let directory = versions.join(version);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(NODE), b"node").unwrap();
            if version != "2026.12.1-bbbbbbb" {
                // 没有 index.js 的是还没装完的，不挑它。
                std::fs::write(directory.join("index.js"), b"js").unwrap();
            }
        }
        let registered = versions.join("2026.11.9-aaaaaaa").join(NODE);
        std::fs::remove_dir_all(versions.join("2026.11.9-aaaaaaa")).unwrap();
        let (program, leading) = launcher(&registered).unwrap();
        assert_eq!(program, versions.join("2026.11.22-e9042b2").join(NODE));
        assert_eq!(
            leading,
            vec![
                versions
                    .join("2026.11.22-e9042b2")
                    .join("index.js")
                    .into_os_string()
            ]
        );
    }

    #[test]
    fn 只读的规则写在单独的配置目录里_接着登记的对话() {
        let data_root = tempfile::tempdir().unwrap();
        let program = data_root.path().join(if cfg!(windows) {
            "cursor-agent.exe"
        } else {
            "cursor-agent"
        });
        std::fs::write(&program, b"program").unwrap();
        let binding = binding(program);
        let user = tempfile::tempdir().unwrap();
        let chats = user.path().join("chats");
        // 没有这个对话就不起：它会拿同一个对话号另起一个空的。
        assert_eq!(
            command_with(&binding, data_root.path(), &chats)
                .unwrap_err()
                .code,
            "receiver.host_task_missing"
        );
        std::fs::create_dir_all(chats.join("0123456789abcdef").join(&binding.task_id)).unwrap();
        let command = command_with(&binding, data_root.path(), &chats).unwrap();
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--resume", &binding.task_id])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--output-format", "json"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--mode", "ask"]));
        assert!(
            !args.iter().any(|arg| arg == "--force"
                || arg == "--yolo"
                || arg == "-f"
                || arg == "--continue"),
            "{args:?}"
        );
        // 提示走标准输入：参数里没有提示。
        assert_eq!(args.last().unwrap(), &binding.task_id);
        let config = command
            .as_std()
            .get_envs()
            .find(|(name, _)| *name == "CURSOR_CONFIG_DIR")
            .and_then(|(_, value)| value)
            .map(PathBuf::from)
            .unwrap();
        assert!(config.starts_with(data_root.path()));
        let written: Value =
            serde_json::from_slice(&std::fs::read(config.join("cli-config.json")).unwrap())
                .unwrap();
        assert_eq!(written["permissions"]["deny"], json!(DENIED));
        assert_eq!(written["permissions"]["allow"], json!([]));
        // 对话库是用户自己的：这一轮写进的就在用户的对话里。
        assert!(same_directory(&config.join("chats"), &chats));
        std::fs::write(config.join("chats").join("probe"), b"x").unwrap();
        assert!(chats.join("probe").is_file());
    }

    #[test]
    fn 对话库照它自己的规矩找() {
        let lookup = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            }
        };
        assert_eq!(
            user_chats(lookup(&[
                ("CURSOR_CONFIG_DIR", "/c"),
                ("XDG_CONFIG_HOME", "/x")
            ])),
            Some(PathBuf::from("/c").join("chats"))
        );
        assert_eq!(
            user_chats(lookup(&[
                ("CURSOR_CONFIG_DIR", "  "),
                ("XDG_CONFIG_HOME", "/x")
            ])),
            Some(PathBuf::from("/x").join("cursor").join("chats"))
        );
        let only_home: &'static [(&'static str, &'static str)] = if cfg!(windows) {
            &[("USERPROFILE", "/h")]
        } else {
            &[("HOME", "/h")]
        };
        assert_eq!(
            user_chats(lookup(only_home)),
            Some(PathBuf::from("/h").join(".cursor").join("chats"))
        );
        assert_eq!(user_chats(lookup(&[])), None);
    }

    #[test]
    fn 链接指错了重建_以前另起的对话挪开留着() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let mine = root.path().join("mine");
        let other = root.path().join("other");
        for directory in [&config, &mine, &other] {
            std::fs::create_dir_all(directory).unwrap();
        }
        // 以前没有链接时在这里另起的对话。
        std::fs::create_dir_all(config.join("chats").join("forked")).unwrap();
        link_chats(&config, &mine).unwrap();
        assert!(same_directory(&config.join("chats"), &mine));
        let moved: Vec<_> = std::fs::read_dir(&config)
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| {
                name.starts_with("chats-")
                    && Path::new(name)
                        .extension()
                        .is_some_and(|extension| extension == "old")
            })
            .collect();
        assert_eq!(moved.len(), 1);
        assert!(config.join(&moved[0]).join("forked").is_dir());
        // 再跑一次不动它。
        link_chats(&config, &mine).unwrap();
        assert!(same_directory(&config.join("chats"), &mine));
        // 用户的对话库换了地方，链接跟着换，原来指着的目录不碰。
        std::fs::write(mine.join("keep"), b"x").unwrap();
        link_chats(&config, &other).unwrap();
        assert!(same_directory(&config.join("chats"), &other));
        assert!(mine.join("keep").is_file());
    }
}
