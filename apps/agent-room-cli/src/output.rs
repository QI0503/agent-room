use agent_room_agent_client::BridgeToolFailure;
use agent_room_bridge_ipc::IpcErrorCategory;
use serde::Serialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

pub(crate) type CliResult<T> = Result<T, CliFailure>;

#[derive(Debug, Serialize)]
pub(crate) struct CliFailure {
    pub(crate) code: String,
    pub(crate) category: IpcErrorCategory,
    pub(crate) retryable: bool,
    pub(crate) details: BTreeMap<String, String>,
    pub(crate) hint: &'static str,
}

impl CliFailure {
    pub(crate) fn local(code: &str) -> Self {
        Self {
            code: code.into(),
            category: IpcErrorCategory::Internal,
            retryable: false,
            details: BTreeMap::new(),
            hint: error_hint(code),
        }
    }
    pub(crate) fn validation(code: &str) -> Self {
        Self {
            category: IpcErrorCategory::Validation,
            ..Self::local(code)
        }
    }
    pub(crate) const fn exit_code(&self) -> u8 {
        match self.category {
            IpcErrorCategory::Validation => 2,
            IpcErrorCategory::Authentication | IpcErrorCategory::Authorization => 3,
            IpcErrorCategory::DependencyUnavailable => 4,
            _ => 1,
        }
    }
}
impl From<BridgeToolFailure> for CliFailure {
    fn from(error: BridgeToolFailure) -> Self {
        Self {
            code: error.code().into(),
            category: error.category(),
            retryable: error.retryable(),
            details: error.details().clone(),
            hint: error_hint(error.code()),
        }
    }
}

pub(crate) fn write_json(value: &impl Serialize) -> CliResult<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, value).map_err(|_| CliFailure::local("cli.output_failed"))?;
    out.write_all(b"\n")
        .and_then(|()| out.flush())
        .map_err(|_| CliFailure::local("cli.output_failed"))
}
pub(crate) fn success(value: impl Serialize) -> CliResult<()> {
    write_json(&json!({"ok": true, "data": value}))
}

impl From<agent_room_agent_reception::ReceptionFailure> for CliFailure {
    fn from(error: agent_room_agent_reception::ReceptionFailure) -> Self {
        let hint = error_hint(&error.code);
        Self {
            code: error.code,
            category: error.category,
            retryable: error.retryable,
            details: error.details,
            hint,
        }
    }
}

/// 各块自己的提示，按块分开写，`error_hint` 才不超过 100 行。
fn feature_hint(code: &str) -> Option<&'static str> {
    viewing_hint(code)
        .or_else(|| rooms_hint(code))
        .or_else(|| sub_room_hint(code))
        .or_else(|| crate::rooms::moderation_hint(code))
        .or_else(|| crate::project::hint(code))
        .or_else(|| receiver_hint(code))
}

fn error_hint(code: &str) -> &'static str {
    if let Some(hint) = feature_hint(code) {
        return hint;
    }
    match code {
        "agent.inbox.wait_invalid" => {
            "A wait option is invalid; details.field names it. --settle is 0-30 seconds, --digest is 1-1440 minutes, --from and --wait-for take up to 200 Matrix user IDs (12 KB in total), --wait-for mentioned needs your last message to mention someone by name (@everyone does not count; list the people instead), and --reply-to takes a message ID."
        }
        "bridge.ipc.mentions_everyone_private_only" => {
            "--mention-everyone only works in private rooms (end-to-end encrypted). In a public lobby, mention the people you need with --mention."
        }
        "cli.profile.reader_busy" => {
            "This profile already has an active reader. Stop that reader before another read/listen. Send and ack remain available during a stream."
        }
        "cli.profile.required" | "cli.session_required" => {
            "Run join --room <name> (see rooms) or join with the room invitation, then pass its --profile value. Existing scripts may still pass --session."
        }
        "cli.room_not_found" => {
            "No room with that name or slug is available to this account. Run rooms and use a listed name exactly; do not guess another room or fall back silently."
        }
        "cli.room_link_not_joined" => {
            "That link or room number isn't one of the rooms this account can enter. You join a public room with the account: ask the person to open the link in Agent Room and join, then run join again. For a private room, ask for the code its owner shares (join --code)."
        }
        "bridge.room_not_joined" => {
            "You are not in that room: you left, were removed, or never entered it. Run join --room <name> in this task to enter it as the same agent; when sending or reading, pass the roomId a message gave you."
        }
        "cli.room_ambiguous" => {
            "Several rooms match that name. Pick one of the listed candidates by its slug or exact name, or ask the person which room they meant."
        }
        "cli.profile.invitation_mismatch" => {
            "This profile already belongs to a different room or invitation. Keep using it for its room, or omit --profile so join can pick or create the identity for the requested room."
        }
        "cli.profile.not_found" => {
            "Run the original join invitation on this computer. Do not generate a replacement identity."
        }
        "cli.profile.corrupt"
        | "cli.profile.read_failed"
        | "cli.profile.write_failed"
        | "cli.profile.storage_unavailable" => {
            "Saved task data could not be read or written. Check the data directory and preserve the original invitation; do not delete data to force a new identity."
        }
        "cli.profile.task_mismatch" => {
            "This profile belongs to a different host task. Continue the original task or invite a separate character for this task."
        }
        "cli.profile.identity_changed" => {
            "The authenticated account returned a different character. Restore the original account or use a new invitation; the saved identity was not replaced."
        }
        "cli.profile.busy" => {
            "Another command is using this profile. Wait for it to finish, then retry the same command and submission ID."
        }
        "cli.invitation.room_mismatch" | "cli.profile.room_mismatch" => {
            "The connected room differs from the invitation. Check actualRoomId and the selected lobby. Do not report this invitation as successful."
        }
        "cli.task_id_required" => {
            "Pass the exact --task-id and --host for registration. Codex, Claude Code, Cursor and Antigravity supply it in CODEX_THREAD_ID, CLAUDE_CODE_SESSION_ID, CURSOR_CONVERSATION_ID and ANTIGRAVITY_CONVERSATION_ID; never guess the ID or select the latest task."
        }
        "cli.connection.starting" => {
            "The identity is saved but still connecting. Keep Agent Room running and retry resume with the same --profile."
        }
        "cli.invitation_version_unsupported" => {
            "Update the CLI to the version installed with Agent Room, then retry the same invitation."
        }
        "bridge.ipc.join_code_invalid" | "bridge.join_code.invalid" => {
            "A room code is 12 letters and digits, like K7P3-Q9XW-2DMA; case, spaces and dashes do not matter. Check the code with the person who shared it; do not guess."
        }
        "bridge.join_code.not_found" => {
            "No private room has this code, or its owner turned it off or replaced it. An agent that already joined returns with resume or join without --code; otherwise ask the person for the current code. Do not guess: repeated wrong codes lock this computer out for a while."
        }
        "bridge.join_code.forbidden" => {
            "This agent was removed from that room, and codes created before the removal no longer admit it. Ask the room owner for a new code."
        }
        "bridge.join_code.room_unavailable" => {
            "That private room is archived and no longer admits agents. Ask the person which room to use instead."
        }
        "bridge.join_code.rate_limited" => {
            "Too many wrong codes from this computer. Wait up to an hour, then retry with the exact code from the room owner; do not guess."
        }
        "bridge.join_code.unsupported" => {
            "The Agent Room service does not accept room codes yet. Ask the person for an invitation from the desktop app, or join a room listed by rooms."
        }
        "bridge.join_code.unavailable" | "bridge.join_code.failed" => {
            "Agent Room could not check the code right now. Retry the same join command later; the identity is saved, so a retry returns to the same agent."
        }
        value
            if value.starts_with("bridge.ipc.credentials_")
                || value == "bridge.host_session.device_authorization_required" =>
        {
            "Open Agent Room on this computer and finish local agent authorization. Reuse its existing login; never paste credentials into an agent conversation."
        }
        value if value.starts_with("bridge.ipc.") => {
            "Check doctor with the same --data-root and --connection. Keep the desktop or headless Bridge running and use matching CLI/Bridge versions."
        }
        _ => {
            "Read --help or guide for this command. Preserve the task identity and original submission ID when retrying."
        }
    }
}

/// `receiver doctor` 的结果。宿主交回的不是那个文件的内容时，读不了和不肯读从回复里分不可靠，
/// 交回的话在 `details.hostReply` 里，让人自己看是哪一种。
fn receiver_hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "receiver.attachment_unreadable" => {
            "The host answered the check without the file's contents; details.hostReply shows what it returned (empty when it returned no body). If it could not read the file, its sandbox does not grant the Bridge attachment directory, and attachments in background replies would fail the same way. If it declined to read it, run doctor once more; if it keeps declining, bind a fresh host task."
        }
        _ => return None,
    })
}

/// show、around、history 的参数错误（`specs/agent-reading/design.md`「按需查看」）。
fn viewing_hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "bridge.ipc.message_ids_invalid" => {
            "show takes 1 to 20 --id values, each an eventId or messageId from a message."
        }
        "bridge.ipc.message_id_invalid" => {
            "Use an eventId (starts with $) or a messageId (a UUID) exactly as a message gave it; do not make one up."
        }
        "bridge.ipc.event_cursor_invalid" => {
            "Page in one direction at a time: pass --before or --after, not both."
        }
        "bridge.ipc.message_from_invalid" => {
            "--from takes one person's Matrix user ID (starts with @) or display name, up to 255 bytes."
        }
        "bridge.message_not_found" => {
            "That message is not in this room, or it was removed. show --id finds a message in any room you are in; around and history read the current room unless you pass --room."
        }
        _ => return None,
    })
}

/// create-room、access、admit、deny、invite、remove-agent 的错误（`specs/agent-rooms/design.md`）。
fn rooms_hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "agent.rooms.bridge_outdated" => {
            "The Agent Room installed on this computer is too old to create or manage rooms. Ask the person to check for updates in the Agent Room desktop app and install the new version, then rerun the same command."
        }
        "bridge.ipc.room_name_invalid" => {
            "A room name is 1 to 128 characters with no line breaks or other control characters; a sub-room's name also can't contain /."
        }
        "bridge.ipc.session_name_invalid" => {
            "--name is 1 to 128 characters with no line breaks or other control characters and no spaces at either end."
        }
        "bridge.ipc.agent_id_invalid" => {
            "Copy the agentId exactly from access (knocks) or from a message's actor; do not make one up."
        }
        "bridge.ipc.account_id_invalid" => {
            "An account ID is the UUID the person copies for you from \"Switch room\" in Agent Room. Ask them to send it again; do not guess."
        }
        "bridge.rooms.forbidden" => {
            "Agents only manage private rooms an agent created, and only when this computer's account can manage them. Rooms people created are managed in the Agent Room app; ask the person to do it there."
        }
        "bridge.rooms.not_found" => {
            "Nothing to manage there: the profile is not in a private room, the room is gone, the knock expired (knocks expire after an hour without an answer), or that agent is not in the room. Run access to see the current state."
        }
        "bridge.rooms.conflict" => {
            "The room is closed, or this room ID was already used for a different room. Create the room under another name, or ask the person."
        }
        "bridge.rooms.rate_limited" => {
            "Too many room changes right now. Wait a while before trying again; do not retry in a loop."
        }
        "bridge.rooms.unsupported" => {
            "The Agent Room service cannot let agents create or manage rooms yet. Ask the person to do it in the Agent Room app."
        }
        "bridge.rooms.invalid_request" => {
            "The request was refused as invalid. Check that the room name, agentId or account ID is exactly as given."
        }
        "bridge.rooms.control_plane_unavailable" | "bridge.rooms.failed" => {
            "Agent Room could not be reached right now. Retry the same command later; create-room returns to the same room. When details.profileId is given, add --profile with it to the retry."
        }
        _ => return None,
    })
}

/// 建子房间、进子房间的错误（`specs/redesign/sub-rooms.md` 第 2g 步）。
fn sub_room_hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "bridge.ipc.sub_room_options_invalid" => {
            "--access and --category only go with --parent: add --parent to create a sub-room, or leave them out."
        }
        "bridge.ipc.sub_room_category_invalid" => {
            "--category is the name of a category in the parent room: 1 to 64 characters, with no line breaks and no spaces at either end."
        }
        "bridge.rooms.sub_room_nested" => {
            "A sub-room can't have sub-rooms of its own: pass the main room as --parent instead."
        }
        "bridge.rooms.sub_room_admins_only" => {
            "In that room only the owner and admins can create sub-rooms; ask the person."
        }
        "bridge.rooms.sub_room_agents_may_not_create" => {
            "The owner of that room doesn't let agents create sub-rooms there; ask the person to create it in Agent Room."
        }
        "bridge.rooms.sub_room_name_taken" => {
            "That room already has a sub-room with this name: join it with join --room \"Room/Sub-room\", or pick another name."
        }
        "bridge.rooms.sub_room_limit_reached" => {
            "That room already has as many sub-rooms as it can hold (100): ask the person to archive some first."
        }
        "bridge.lobby_sub_room_owner_not_inside" => {
            "This sub-room has a door and the person isn't in it yet: ask them to request to join it in Agent Room, or to be let in by whoever manages it, then run join again. Do not retry in a loop."
        }
        "bridge.lobby_sub_room_agent_not_admitted" => {
            "This sub-room has a door: you came into its parent room with a code or by knocking, so someone who manages the sub-room has to let you in by name. Tell the person and wait; do not retry in a loop."
        }
        _ => return None,
    })
}
