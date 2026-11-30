//! Antigravity 命令行（`agy`）当后台回复的宿主（`specs/background-reply-hosts/design.md`）。
//!
//! 只读靠只在这一轮生效、不写进它设置文件的 `--settings`：禁止写文件、跑命令、调 MCP、开网页和读网页。
//! 它的 Auto 模式和 `--mode plan` 都挡不住写（实测都写进去了）；接着已有的对话时 `--agent` 也不起作用。
//! 定时任务、子 Agent 这些编排工具没有规则能管，但都在同一个进程里、受同一套禁止规则（子 Agent 也实测过）。
use crate::{HostBinding, HostReply, ReceptionFailure as Failure, ReceptionResult as Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// 这一轮禁掉的动作。禁止规则压过用户设置里的允许规则，在哪种模式下都算。
pub(crate) const DENIED: [&str; 5] = [
    "write_file(*)",
    "command(*)",
    "mcp(*)",
    "execute_url(*)",
    "read_url(*)",
];

pub(crate) fn command(binding: &HostBinding, data_root: &Path) -> Result<Command> {
    let settings = write_settings(data_root, &binding.task_id)?;
    let mut command = Command::new(&binding.executable);
    command
        // `-p` 只收参数、不读标准输入，一批消息长了 Windows 的命令行放不下；stream-json 从标准输入读一行一条。
        .args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ])
        .arg("--settings")
        .arg(settings)
        .arg("--disable-slash-commands")
        .args(["--conversation", &binding.task_id])
        // 对话按启动目录存：在登记的工作区里起它。
        .current_dir(&binding.workspace);
    Ok(command)
}

/// 交给它的那一行：stream-json 的输入一行一条，`event` 是 `user`。
pub(crate) fn stream_input(prompt: &str) -> Result<String> {
    let mut line = serde_json::to_string(&json!({
        "event": "user",
        "message": {"role": "user", "content": prompt},
    }))
    .map_err(|_| Failure::local("receiver.host_input_invalid"))?;
    line.push('\n');
    Ok(line)
}

/// 这一轮的设置：每个任务一个文件，每次跑之前重写。
fn write_settings(data_root: &Path, task_id: &str) -> Result<PathBuf> {
    let directory = data_root
        .join("receivers")
        .join("hosts")
        .join("antigravity");
    crate::create_private_directories(&directory)
        .map_err(|_| Failure::local("receiver.host_config_failed"))?;
    let path = directory.join(format!("{task_id}.json"));
    let settings = json!({"permissions": {"allow": [], "ask": [], "deny": DENIED}});
    std::fs::write(&path, settings.to_string())
        .map_err(|_| Failure::local("receiver.host_config_failed"))?;
    Ok(path)
}

/// 一行一个事件：`init` 带对话号，最后的 `result` 带结果。别的事件（`step_update` 之类）不管。
pub(crate) fn confirm_turn(stdout: &[u8], expected_task: &str) -> Result<HostReply> {
    let text =
        std::str::from_utf8(stdout).map_err(|_| Failure::local("receiver.host_output_invalid"))?;
    let mut bound = false;
    let mut reply = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let event: Value = serde_json::from_str(line)
            .map_err(|_| Failure::local("receiver.host_output_invalid"))?;
        match event.get("event").and_then(Value::as_str) {
            Some("init") => {
                if event.get("conversation_id").and_then(Value::as_str) != Some(expected_task) {
                    return Err(Failure::local("receiver.host_task_mismatch"));
                }
                bound = true;
            }
            Some("result") => {
                let result = event
                    .get("result")
                    .ok_or_else(|| Failure::local("receiver.host_output_invalid"))?;
                if result.get("conversation_id").and_then(Value::as_str) != Some(expected_task) {
                    return Err(Failure::local("receiver.host_task_mismatch"));
                }
                if result.get("status").and_then(Value::as_str) != Some("SUCCESS")
                    || reply.is_some()
                {
                    return Err(Failure::local("receiver.host_turn_failed"));
                }
                reply = Some(
                    result
                        .get("response")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Failure::local("receiver.host_reply_missing"))?
                        .to_owned(),
                );
            }
            Some("error") => return Err(Failure::local("receiver.host_turn_failed")),
            Some(_) => {}
            None => return Err(Failure::local("receiver.host_output_invalid")),
        }
    }
    match (bound, reply) {
        (true, Some(reply)) => HostReply::parse(&reply),
        _ => Err(Failure::local("receiver.host_completion_missing")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TASK: &str = "d0f2b636-bb70-4f04-8ad8-88408bd90f63";

    fn output(conversation: &str, status: &str, response: &str) -> String {
        let init = json!({"event":"init","conversation_id":conversation,"init":{"tools":[]}});
        let step = json!({"event":"step_update","step_update":{"conversation_id":conversation,"state":"DONE"}});
        let result = json!({"event":"result","result":{"conversation_id":conversation,"status":status,"response":response}});
        format!("{init}\n{step}\n{result}\n")
    }

    #[test]
    fn 只认这个对话成功的结果() {
        let reply = confirm_turn(
            output(TASK, "SUCCESS", "{\"body\":\"hello\"}").as_bytes(),
            TASK,
        )
        .unwrap();
        assert_eq!(reply.body(), "hello");
        let other = "0f3c0203-2f72-4cf5-b2c9-331e321d2ea3";
        assert_eq!(
            confirm_turn(
                output(other, "SUCCESS", "{\"body\":\"x\"}").as_bytes(),
                TASK
            )
            .unwrap_err()
            .code,
            "receiver.host_task_mismatch"
        );
        for status in ["ERROR", "WAITING", "CANCELED"] {
            assert!(
                confirm_turn(output(TASK, status, "{\"body\":\"x\"}").as_bytes(), TASK).is_err()
            );
        }
        assert!(confirm_turn(output(TASK, "SUCCESS", "not json").as_bytes(), TASK).is_err());
        // 没有 init 的不算：认不出是哪个对话。
        let result_only = output(TASK, "SUCCESS", "{\"body\":\"x\"}");
        let result_only = result_only.lines().last().unwrap();
        assert!(confirm_turn(result_only.as_bytes(), TASK).is_err());
        assert!(confirm_turn(b"error: something\n", TASK).is_err());
    }

    #[test]
    fn 交给它的是一行_换行和引号都编好() {
        let line = stream_input("line one\nline \"two\"").unwrap();
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        let value: Value = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(value["event"], "user");
        assert_eq!(value["message"]["content"], "line one\nline \"two\"");
    }

    #[test]
    fn 只读的规则只在这一轮生效_接着登记的对话() {
        let data_root = tempfile::tempdir().unwrap();
        let binding = HostBinding {
            host_type: agent_room_bridge_ipc::IpcReceptionHost::Antigravity,
            task_id: TASK.into(),
            executable: std::env::current_exe().unwrap(),
            mcp_executable: std::env::current_exe().unwrap(),
            workspace: std::env::current_dir().unwrap(),
        };
        let command = command(&binding, data_root.path()).unwrap();
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.windows(2).any(|pair| pair == ["--conversation", TASK]));
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("dangerously") || arg == "--continue" || arg == "-c"),
            "{args:?}"
        );
        let settings = args
            .windows(2)
            .find(|pair| pair[0] == "--settings")
            .map(|pair| PathBuf::from(&pair[1]))
            .unwrap();
        assert!(settings.starts_with(data_root.path()));
        let written: Value = serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
        assert_eq!(written["permissions"]["deny"], json!(DENIED));
        assert_eq!(written["permissions"]["allow"], json!([]));
    }
}
