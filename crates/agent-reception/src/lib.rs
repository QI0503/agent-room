//! Durable, ordered reception shared by the desktop and CLI.
mod antigravity;
mod claude;
mod codex;
mod cursor;
mod error;
mod execution;
mod host;
mod model;
mod receipt;
mod reply;
mod runtime;
mod store;
pub use error::{ReceptionFailure, ReceptionResult};
pub use host::{
    HostBinding, HostContractReport, SuppliedAttachment, supplies_attachments, verify_host_contract,
};
pub use model::*;
pub use reply::HostReply;
pub use runtime::{ReceiverContext, ReceiverMode, run};
pub use store::{ReceiverStore, load_binding};

use agent_room_agent_client::BridgeToolClient;
use agent_room_bridge_ipc::{IpcMethod, IpcResponse};
fn scoped(session_id: &str, method: IpcMethod) -> IpcMethod {
    IpcMethod::WithSession {
        session_id: session_id.to_owned(),
        method: Box::new(method),
    }
}
async fn call(backend: &dyn BridgeToolClient, method: IpcMethod) -> ReceptionResult<IpcResponse> {
    method
        .validate()
        .map_err(|e| ReceptionFailure::validation(e.code()))?;
    backend.invoke(method).await.map_err(Into::into)
}

pub(crate) fn create_private_directories(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// An explicit host boundary keeps delivery and cursor decisions testable without a model.
pub type HostFuture<'a> =
    std::pin::Pin<Box<dyn Future<Output = ReceptionResult<HostReply>> + Send + 'a>>;
pub trait HostRunner: Send + Sync {
    fn resume<'a>(&'a self, delivery: HostDelivery<'a>) -> HostFuture<'a>;
}
pub struct HostDelivery<'a> {
    pub binding: &'a HostBinding,
    pub data_root: &'a std::path::Path,
    pub service: &'a str,
    pub session_id: &'a str,
    pub submission_id: &'a str,
    /// 这一批新消息，旧的在前；自己发的不在里面。
    pub messages: &'a [agent_room_bridge_ipc::IpcMessagePreviewSummary],
    /// 为什么叫醒它：有人找它，还是到了定时看一眼的时候。
    pub wake: &'a agent_room_bridge_ipc::wake::IpcWake,
    /// 回复挂在哪条消息下面（messageId）。
    pub reply_to: &'a str,
    /// 新消息太多时没给的条数。
    pub skipped: usize,
    /// 这一批前面补不回来的几段：同步时一次来得太多，往回补到上限还没接上。
    pub gaps: &'a [agent_room_bridge_ipc::IpcTimelineGap],
    /// 接收端替拿不到 Agent Room 工具的宿主先打开的附件（[`supplies_attachments`]）；别的宿主是空的。
    pub attachments: &'a [SuppliedAttachment],
}
pub struct NativeHost;
impl HostRunner for NativeHost {
    fn resume<'a>(&'a self, delivery: HostDelivery<'a>) -> HostFuture<'a> {
        Box::pin(host::resume(delivery))
    }
}
