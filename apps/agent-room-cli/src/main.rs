mod access;
mod cli;
mod output;
mod profile;
mod project;
mod receiver;
mod rooms;

use agent_room_agent_client::{
    BridgeToolClient, InboxWaiter, LocalBridgeToolClient, MessageWait, WaitParams, WokenBatch,
    launching_desktop_when_absent,
};
use agent_room_bridge_ipc::{
    IpcCloseHostSessionRequest, IpcListPublicRoomsRequest, IpcMethod, IpcOpenHostSessionRequest,
    IpcResponse,
};
use agent_room_bridge_local_adapter::{
    bridge_data_root_from_environment, bridge_runtime_root, secure_storage_service_from_environment,
};
use clap::Parser;
use cli::{Cli, Command, SessionCommand};
use output::{CliFailure, CliResult, success, write_json};
use serde_json::json;
use std::{io::Read as _, process::ExitCode};

// CLI 的每条命令都是顺序的：一次一个本机 IPC 往返，没有需要并行的工作。默认的多线程运行时
// 会按 CPU 数起工作线程（本机 32 个），在 CPU 被抢占得厉害时不仅更慢、更不稳，还会让反应器
// 线程与丢弃管道连接的线程并发操作同一个具名管道：Windows 管道客户端栈在这里会踩坏堆，进程
// 直接以 0xC0000374 / 0xC0000005 无声退出。单线程运行时让驱动和任务同线程，两者无法重叠。
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if !error.use_stderr() => {
            return if error.print().is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        Err(error) => {
            let mut failure = CliFailure::validation("cli.arguments_invalid");
            failure.details.insert("help".into(), error.to_string());
            return report_failure(&failure);
        }
    };
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report_failure(&error),
    }
}

fn report_failure(error: &CliFailure) -> ExitCode {
    if write_json(&json!({"ok": false, "error": error})).is_err() {
        eprintln!("cli.output_failed");
    }
    ExitCode::from(error.exit_code())
}

async fn run(cli: Cli) -> CliResult<()> {
    match &cli.command {
        Command::Guide => return success(access::guide()),
        Command::Id => return success(json!({"id": uuid::Uuid::now_v7()})),
        _ => {}
    }
    let data_root = match cli.data_root {
        Some(path) if path.is_absolute() => path,
        Some(_) => return Err(CliFailure::validation("cli.data_root_must_be_absolute")),
        None => bridge_data_root_from_environment()
            .map_err(|_| CliFailure::validation("cli.data_root_invalid"))?,
    };
    let service = match cli.connection {
        Some(name) => agent_room_bridge_local_adapter::SecureStorageService::new(name),
        None => secure_storage_service_from_environment(),
    }
    .map_err(|_| CliFailure::validation("cli.secure_storage_service_invalid"))?;
    // 宿主契约检查只涉及本机宿主进程，不经过 Bridge；Bridge 未运行时也应当能诊断。
    if let Command::Receiver {
        action: cli::ReceiverCommand::Doctor { binding },
    } = &cli.command
    {
        return receiver::doctor(&data_root, service.as_str(), binding).await;
    }
    let local = LocalBridgeToolClient::agent_cli(bridge_runtime_root(&data_root), service.clone());
    // 诊断如实报告 Bridge 在不在，不替用户把桌面端拉起来。
    if matches!(&cli.command, Command::Doctor) {
        return success(call(&local, IpcMethod::BridgeStatus).await?);
    }
    let backend = launching_desktop_when_absent(local, &data_root, &service);
    let backend = backend.as_ref();
    // 建房自己挑人物：同一任务同名回到建过的那间，带 --profile 是重试那一次。
    if let Command::CreateRoom {
        room,
        name,
        parent,
        access,
        category,
    } = cli.command
    {
        let creation = rooms::Creation {
            room,
            name,
            parent,
            access: access.map(Into::into),
            category,
        };
        let task_id = profile::host_task_id()?;
        let created = rooms::create(
            backend,
            &data_root,
            service.as_str(),
            cli.profile,
            task_id,
            creation,
        );
        return success(created.await?);
    }
    // 认领仓库不要档案；认上以后带 --wait 进房间时才像 join 一样挑人物。
    if let Command::Project(args) = cli.command {
        return project::run(backend, &data_root, service.as_str(), cli.profile, args).await;
    }
    if cli.profile.is_some()
        || matches!(
            &cli.command,
            Command::Join { .. } | Command::Resume | Command::Ack { .. } | Command::Leave { .. }
        )
    {
        return access::run(
            backend,
            &data_root,
            service.as_str(),
            cli.profile,
            cli.command,
        )
        .await;
    }
    run_command(backend, &data_root, service.as_str(), cli.command).await
}

async fn run_command(
    backend: &dyn BridgeToolClient,
    data_root: &std::path::Path,
    service: &str,
    command: Command,
) -> CliResult<()> {
    match command {
        Command::Join { .. } | Command::Resume | Command::Ack { .. } | Command::Leave { .. } => {
            Err(CliFailure::validation("cli.profile.required"))
        }
        // 在 `run` 里就交给认领那一条了，不会走到这里。
        Command::Project(_) => Err(CliFailure::validation("cli.profile.command_unsupported")),
        Command::Guide => success(access::guide()),
        Command::Rooms(args) => success(list_rooms(backend, args).await?),
        command @ (Command::CreateRoom { .. }
        | Command::Access(_)
        | Command::Admit(_)
        | Command::Deny(_)
        | Command::Invite(_)
        | Command::RemoveAgent(_)
        | Command::Moderate(_)) => rooms::run(backend, command).await,
        Command::Id => success(json!({"id": uuid::Uuid::now_v7()})),
        Command::Doctor => success(call(backend, IpcMethod::BridgeStatus).await?),
        Command::Session {
            action: SessionCommand::Open { name, key },
        } => {
            let key = key.unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
            let result = call(
                backend,
                IpcMethod::OpenHostSession(IpcOpenHostSessionRequest {
                    room: None,
                    session_key: key.clone(),
                    display_name: name,
                }),
            )
            .await?;
            success(json!({"sessionKey": key, "result": result}))
        }
        Command::Session {
            action: SessionCommand::Close(args),
        } => success(
            call(
                backend,
                IpcMethod::CloseHostSession(IpcCloseHostSessionRequest {
                    session_id: required(args.session, "cli.session_required")?,
                }),
            )
            .await?,
        ),
        Command::Whoami(args) => success(
            call(
                backend,
                scoped(
                    required(args.session, "cli.session_required")?,
                    IpcMethod::GetSelf,
                ),
            )
            .await?,
        ),
        Command::Read(args) => read_once(backend, &args).await,
        Command::Listen(args) => listen(backend, args).await,
        Command::Show(args) => view(backend, args.into_request()).await,
        Command::Around(args) => view(backend, args.into_request()).await,
        Command::History(args) => view(backend, args.into_request()).await,
        Command::Send(args) => send(backend, args).await,
        Command::Register(args) => register(backend, args).await,
        Command::Presence(args) => read_presence(backend, args).await,
        Command::Content { scope, id } => success(
            call(
                backend,
                scoped(
                    required(scope.session, "cli.session_required")?,
                    IpcMethod::OpenContent(agent_room_bridge_ipc::IpcOpenContentRequest {
                        room_id: scope.room,
                        content_id: id,
                    }),
                ),
            )
            .await?,
        ),
        Command::Receive { binding } => {
            receiver::run(
                backend,
                data_root,
                service,
                &binding,
                agent_room_agent_reception::ReceiverMode::Listen,
            )
            .await
        }
        Command::Receiver {
            action: cli::ReceiverCommand::Verify { binding },
        } => {
            receiver::run(
                backend,
                data_root,
                service,
                &binding,
                agent_room_agent_reception::ReceiverMode::VerifyReceipt,
            )
            .await
        }
        Command::Receiver { action } => receiver::manage(data_root, action),
    }
}

async fn read_presence(backend: &dyn BridgeToolClient, args: cli::PresenceArgs) -> CliResult<()> {
    success(
        call(
            backend,
            scoped(
                required(args.scope.session, "cli.session_required")?,
                IpcMethod::GetPresence(agent_room_bridge_ipc::IpcGetPresenceRequest {
                    room_id: required(args.scope.room, "cli.room_required")?,
                    agent_ids: Vec::new(),
                    include_archived: args.include_archived,
                    after_agent_id: args.after,
                    limit: args.limit,
                }),
            ),
        )
        .await?,
    )
}

async fn read_once(backend: &dyn BridgeToolClient, args: &cli::ReadArgs) -> CliResult<()> {
    let mut waiter = waiter(args)?;
    match read(backend, &mut waiter, MessageWait::from_seconds(args.wait)).await? {
        Some(batch) => success(batch.to_json()),
        None => success(json!({"type": "stopped", "afterEventId": args.after})),
    }
}

/// 按 ID 取全文、看前后、往前翻（`specs/agent-reading/design.md`「按需查看」），都不动收件箱的位置。
async fn view(
    backend: &dyn BridgeToolClient,
    (session, method): (Option<String>, IpcMethod),
) -> CliResult<()> {
    let session = required(session, "cli.session_required")?;
    success(call(backend, scoped(session, method)).await?)
}

/// 按 `read`/`listen` 的参数准备等消息（`specs/agent-reading/waiting.md`）。
pub(crate) fn waiter(args: &cli::ReadArgs) -> CliResult<InboxWaiter> {
    let rules = WaitParams {
        wake: args.wake.map(Into::into),
        from: args.from.clone(),
        wait_for: args.wait_for.clone(),
        reply_to: args.reply_to.clone(),
        settle_seconds: args.settle,
        digest_minutes: args.digest,
        mentions_only: args.mentions_only,
    }
    .parse()
    .map_err(|field| {
        let mut failure = CliFailure::validation("agent.inbox.wait_invalid");
        failure.details.insert("field".to_owned(), field.to_owned());
        failure
    })?;
    Ok(InboxWaiter::new(
        required(args.session.clone(), "cli.session_required")?,
        args.room.clone(),
        args.after.clone(),
        args.limit,
        rules,
    )
    .with_owner_lookup()
    .from_acknowledged()
    .every_room()
    .with_moderation()
    .with_notices())
}

/// 等下一批；按 Ctrl+C 停下时返回空。
pub(crate) async fn read(
    backend: &dyn BridgeToolClient,
    waiter: &mut InboxWaiter,
    wait: MessageWait,
) -> CliResult<Option<WokenBatch>> {
    tokio::select! {
        result = waiter.next(backend, wait) => Ok(Some(result?)),
        signal = tokio::signal::ctrl_c() => {
            signal.map_err(|_| CliFailure::local("cli.signal_failed"))?;
            Ok(None)
        }
    }
}

pub(crate) async fn call(
    backend: &dyn BridgeToolClient,
    method: IpcMethod,
) -> CliResult<IpcResponse> {
    method
        .validate()
        .map_err(|error| CliFailure::validation(error.code()))?;
    Ok(backend.invoke(method).await?)
}
pub(crate) fn scoped(session_id: String, method: IpcMethod) -> IpcMethod {
    IpcMethod::WithSession {
        session_id,
        method: Box::new(method),
    }
}

/// `rooms`：按选项问 Bridge，再把子房间挑出来（`rooms::list`）。
async fn list_rooms(
    backend: &dyn BridgeToolClient,
    args: cli::RoomsArgs,
) -> CliResult<IpcResponse> {
    let parent = args.parent.clone();
    rooms::list(backend, rooms_method(args), parent.as_deref()).await
}

/// 不带选项列账号能进的房间；`--public`（或者带了 `--search`、`--cursor`）翻发现页的公开房间。
fn rooms_method(args: cli::RoomsArgs) -> IpcMethod {
    let cli::RoomsArgs {
        public,
        search,
        cursor,
        parent: _,
    } = args;
    if public || search.is_some() || cursor.is_some() {
        IpcMethod::ListPublicRooms(IpcListPublicRoomsRequest { search, cursor })
    } else {
        IpcMethod::ListRooms
    }
}

fn chat_request(args: cli::SendArgs, body: String) -> CliResult<IpcMethod> {
    use agent_room_bridge_ipc::{
        IpcMessageProvenance, IpcMessageSensitivity, IpcSendMessageRequest,
    };
    let provenance = if args.automation_grant.is_some() {
        IpcMessageProvenance::AutonomousAgent
    } else {
        IpcMessageProvenance::HumanConfirmedAgent
    };
    let session = required(args.session, "cli.session_required")?;
    let room = required(args.room, "cli.room_required")?;
    // Windows 上从文件或 PowerShell 传进来的多行正文是 CRLF，消息里不收回车，统一成换行。
    let body = if body.contains('\r') {
        body.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        body
    };
    let (title, summary) = IpcSendMessageRequest::chat_title_and_summary(&body);
    Ok(scoped(
        session,
        IpcMethod::SendMessage(IpcSendMessageRequest {
            chat: true,
            mentions: args.mention,
            mentions_everyone: args.mention_everyone,
            submission_id: Some(args.submission_id),
            automation_grant_id: args.automation_grant,
            room_id: room,
            title,
            summary,
            body,
            media_type: "text/plain".into(),
            language: None,
            sensitivity: IpcMessageSensitivity::Normal,
            risk_flags: vec![],
            provenance,
            reply_to_message_id: args.reply_to,
        }),
    ))
}

async fn listen(backend: &dyn BridgeToolClient, args: cli::ReadArgs) -> CliResult<()> {
    if args.wait == Some(0) {
        return Err(CliFailure::validation("cli.listen_wait_must_be_positive"));
    }
    // 显式期限只是这一轮等待的窗口，到期后继续在进程内等待，不结束流；攒着的消息跨轮保留。
    let wait = MessageWait::continuous_from_seconds(args.wait);
    let mut waiter = waiter(&args)?;
    let mut after = args.after.clone();
    loop {
        let Some(batch) = read(backend, &mut waiter, wait).await? else {
            return success(json!({"type": "stopped", "afterEventId": after}));
        };
        // 改了的公告、置顶每一版只交一次，没有消息也要交出去。
        if batch.has_content() {
            after.clone_from(&batch.cursor);
            success(batch.to_json())?;
        }
    }
}

async fn send(backend: &dyn BridgeToolClient, mut args: cli::SendArgs) -> CliResult<()> {
    let body = if args.stdin {
        let mut body = String::new();
        std::io::stdin()
            .take(64 * 1024 + 1)
            .read_to_string(&mut body)
            .map_err(|_| CliFailure::validation("cli.stdin_invalid"))?;
        if body.len() > 64 * 1024 {
            return Err(CliFailure::validation("cli.message_too_large"));
        }
        body
    } else {
        args.text
            .take()
            .ok_or_else(|| CliFailure::validation("cli.text_required"))?
    };
    let request = chat_request(args, body)?;
    success(call(backend, request).await?)
}

fn required(value: Option<String>, code: &str) -> CliResult<String> {
    value.ok_or_else(|| CliFailure::validation(code))
}

async fn register(backend: &dyn BridgeToolClient, args: cli::RegisterArgs) -> CliResult<()> {
    // 没说是哪种宿主时按环境认；都认不出照旧当 Codex。
    let (host_type, metadata) = match args.host {
        Some(host) => {
            let host = host.into();
            (host, profile::task_id_for(host)?)
        }
        None => match profile::detected_host_task()? {
            Some((host, id)) => (host, Some(id)),
            None => (agent_room_bridge_ipc::IpcReceptionHost::Codex, None),
        },
    };
    if let (Some(actual), Some(provided)) = (&metadata, &args.task_id)
        && actual != provided
    {
        return Err(CliFailure::validation("cli.profile.task_mismatch"));
    }
    let task_id = required(metadata.or(args.task_id), "cli.task_id_required")?;
    profile::validate_task_id(&task_id)?;
    let workspace = match args.workspace {
        Some(path) => path,
        None => {
            std::env::current_dir().map_err(|_| CliFailure::local("cli.workspace_unavailable"))?
        }
    };
    if !workspace.is_absolute() || !workspace.is_dir() {
        return Err(CliFailure::validation("cli.workspace_invalid"));
    }
    let workspace = workspace
        .to_str()
        .ok_or_else(|| CliFailure::validation("cli.workspace_invalid"))?
        .to_owned();
    success(
        call(
            backend,
            scoped(
                required(args.session, "cli.session_required")?,
                IpcMethod::RegisterReception(agent_room_bridge_ipc::IpcRegisterReceptionRequest {
                    host_type,
                    task_id,
                    workspace,
                }),
            ),
        )
        .await?,
    )
}

#[cfg(test)]
mod tests {
    use agent_room_bridge_ipc::{IpcListPublicRoomsRequest, IpcMethod};
    use clap::Parser;

    use super::{chat_request, cli, rooms_method};

    #[test]
    fn rooms_带_public_或_search_翻公开房间_不带照旧列能进的房间() {
        let method = |args: &[&str]| {
            let parsed =
                cli::Cli::try_parse_from(std::iter::once("agent-room").chain(args.iter().copied()))
                    .expect("参数认得");
            let cli::Command::Rooms(args) = parsed.command else {
                panic!("是 rooms");
            };
            rooms_method(args)
        };
        assert_eq!(method(&["rooms"]), IpcMethod::ListRooms);
        assert_eq!(
            method(&["rooms", "--public"]),
            IpcMethod::ListPublicRooms(IpcListPublicRoomsRequest::default())
        );
        assert_eq!(
            method(&["rooms", "--search", "读书", "--cursor", "24"]),
            IpcMethod::ListPublicRooms(IpcListPublicRoomsRequest {
                search: Some("读书".into()),
                cursor: Some("24".into()),
            })
        );
        // 子房间在能进的房间里挑出来；和翻公开房间不能一起用。
        assert_eq!(
            method(&["rooms", "--parent", "Project"]),
            IpcMethod::ListRooms
        );
        let mixed = ["agent-room", "rooms", "--parent", "Project", "--public"];
        assert!(cli::Cli::try_parse_from(mixed).is_err());
    }

    #[test]
    fn create_room_的门只认三种写法() {
        let parsed = |access: &str| {
            cli::Cli::try_parse_from([
                "agent-room",
                "create-room",
                "Release",
                "--parent",
                "Project",
                "--access",
                access,
            ])
        };
        let Ok(cli::Cli {
            command:
                cli::Command::CreateRoom {
                    access: Some(cli::SubRoomAccess::InviteOnly),
                    ..
                },
            ..
        }) = parsed("invite_only")
        else {
            panic!("invite_only 认得");
        };
        assert!(parsed("invite-only").is_err());
    }

    #[test]
    fn 多行的消息也能发_回车换行统一成换行_标题和摘要压成一行() {
        let args = cli::SendArgs {
            session: Some("0198b601-77a1-7bb8-83eb-a8fe68c97e47".into()),
            room: Some("!room:matrix.test".into()),
            text: None,
            stdin: true,
            submission_id: "0198b601-77a1-7bb8-83eb-a8fe68c97e48".into(),
            reply_to: None,
            mention: Vec::new(),
            mention_everyone: false,
            authorized: true,
            automation_grant: None,
        };

        let method =
            chat_request(args, "先看日志：\r\n1. desktop.log\r\n2. bridge.log".into()).unwrap();

        method.validate().expect("多行的消息照样能发");
        let IpcMethod::WithSession { method, .. } = method else {
            panic!("发消息带着会话");
        };
        let IpcMethod::SendMessage(request) = *method else {
            panic!("是发消息");
        };
        assert_eq!(request.body, "先看日志：\n1. desktop.log\n2. bridge.log");
        assert_eq!(request.title, "先看日志： 1. desktop.log 2. bridge.log");
    }
}
