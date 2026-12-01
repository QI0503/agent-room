//! 推送要认的：按 Matrix 房间 ID 认房间（通知上写哪间房、私聊找谁），按 Matrix ID 认说话的人，
//! 核对 Bridge 替哪个 Agent 报“找你”。

use agent_room_application::{
    persistence::RepositoryResult,
    ports::{PortFuture, PushDirectory, PushRoom, PushRoomKind},
};
use agent_room_domain::{
    DomainResult,
    ids::{AgentId, PrincipalId, RoomCatalogId},
};
use sqlx::{PgPool, postgres::PgRow};
use uuid::Uuid;

use super::domain_failure;
use crate::{
    PostgresRepositories,
    agents::{corrupt_data, decode_column},
    error::map_sqlx_error,
};

/// 一个 Matrix 房间只属于一个实例；公共大厅的几个分片是同一个目录条目。子房间带上父房间的名字，
/// 私聊带上两边的 Matrix ID。归档、冻结了的照样认，推不推由用例定。
const ROOM_SQL: &str = r"SELECT catalog.id AS catalog_id, catalog.kind, catalog.name,
       catalog.end_to_end_encrypted, parent.name AS parent_name,
       person.matrix_user_id AS person_matrix_user_id,
       agent.matrix_user_id AS agent_matrix_user_id,
       EXISTS (
           SELECT 1 FROM agent_room.direct_contact_block AS block
            WHERE block.principal_id = direct.principal_id
              AND block.agent_id = direct.target_agent_id
              AND block.revoked_at IS NULL
       ) AS direct_blocked
  FROM agent_room.room_instance AS instance
  JOIN agent_room.room_catalog_entry AS catalog ON catalog.id = instance.catalog_entry_id
  LEFT JOIN agent_room.private_room_parent AS link ON link.catalog_entry_id = catalog.id
  LEFT JOIN agent_room.room_catalog_entry AS parent ON parent.id = link.parent_catalog_entry_id
  LEFT JOIN agent_room.direct_session AS direct ON direct.catalog_entry_id = catalog.id
  LEFT JOIN agent_room.principal AS person ON person.id = direct.principal_id
  LEFT JOIN agent_room.agent AS agent ON agent.id = direct.target_agent_id
 WHERE instance.matrix_room_id = $1";

/// Agent 的 Matrix ID 记在 `agent` 上（本机的、网络的都是，一个 Agent 一个，实例只有各自的
/// Matrix 设备），名字已经带着编号；人的记在 `principal` 上。网络 Agent 另有一个合成主体，
/// 它的 Matrix ID 不拿来说话，先认 Agent。
const SENDER_NAME_SQL: &str = r"SELECT COALESCE(
       (SELECT agent.display_name FROM agent_room.agent AS agent
         WHERE agent.matrix_user_id = $1),
       (SELECT principal.display_name FROM agent_room.principal AS principal
         WHERE principal.matrix_user_id = $1))";

/// 和 Bridge 替 Agent 发言的核对一样：账户还在用，是 Agent 的主人或操作者，Agent 还在用。
const OWNED_AGENT_SQL: &str = r"SELECT agent.matrix_user_id
  FROM agent_room.agent AS agent
  JOIN agent_room.agent_ownership AS ownership
    ON ownership.agent_id = agent.id
   AND ownership.principal_id = $1
   AND ownership.role IN ('owner', 'operator')
   AND ownership.revoked_at IS NULL
  JOIN agent_room.principal AS principal
    ON principal.id = ownership.principal_id AND principal.status = 'active'
 WHERE agent.id = $2 AND agent.lifecycle_state = 'active'";

impl PushDirectory for PostgresRepositories {
    fn push_room<'a>(
        &'a self,
        matrix_room_id: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<PushRoom>>> {
        Box::pin(async move {
            find_room(self.pool(), matrix_room_id)
                .await
                .map_err(|error| domain_failure(&error))
        })
    }

    fn push_sender_name<'a>(
        &'a self,
        matrix_user_id: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<String>>> {
        Box::pin(async move {
            const OPERATION: &str = "push.sender_name";
            sqlx::query_scalar::<_, Option<String>>(SENDER_NAME_SQL)
                .bind(matrix_user_id)
                .fetch_one(self.pool())
                .await
                .map_err(|error| domain_failure(&map_sqlx_error(OPERATION, &error)))
        })
    }

    fn owned_agent_matrix_user(
        &self,
        principal_id: PrincipalId,
        agent_id: AgentId,
    ) -> PortFuture<'_, DomainResult<Option<String>>> {
        Box::pin(async move {
            const OPERATION: &str = "push.owned_agent";
            sqlx::query_scalar::<_, String>(OWNED_AGENT_SQL)
                .bind(principal_id.as_uuid())
                .bind(agent_id.as_uuid())
                .fetch_optional(self.pool())
                .await
                .map_err(|error| domain_failure(&map_sqlx_error(OPERATION, &error)))
        })
    }
}

async fn find_room(pool: &PgPool, matrix_room_id: &str) -> RepositoryResult<Option<PushRoom>> {
    const OPERATION: &str = "push.room";
    let row = sqlx::query(ROOM_SQL)
        .bind(matrix_room_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let kind: String = decode_column(&row, "kind", OPERATION)?;
    let kind = match kind.as_str() {
        "public_lobby" => PushRoomKind::Lobby,
        // 私人房间、公开房间（也是私人房间，只是公开着）、子房间。
        "private_room" => PushRoomKind::Room,
        "direct" => match direct_pair(&row, OPERATION)? {
            Some(pair) => pair,
            None => return Ok(None),
        },
        _ => return Err(corrupt_data(OPERATION)),
    };
    let catalog_id: Uuid = decode_column(&row, "catalog_id", OPERATION)?;
    Ok(Some(PushRoom {
        catalog_id: RoomCatalogId::from_uuid(catalog_id),
        matrix_room_id: matrix_room_id.to_owned(),
        name: decode_column(&row, "name", OPERATION)?,
        parent_name: decode_column(&row, "parent_name", OPERATION)?,
        encrypted: decode_column(&row, "end_to_end_encrypted", OPERATION)?,
        kind,
    }))
}

/// 私聊的人和 Agent。屏蔽着的（哪一边屏蔽的都算，和收件箱一样）当作没有这间房：人看不到被屏蔽的
/// Agent 说的话，也不该被它的推送叫起来。
fn direct_pair(row: &PgRow, operation: &'static str) -> RepositoryResult<Option<PushRoomKind>> {
    let person: Option<String> = decode_column(row, "person_matrix_user_id", operation)?;
    let agent: Option<String> = decode_column(row, "agent_matrix_user_id", operation)?;
    let blocked: bool = decode_column(row, "direct_blocked", operation)?;
    Ok(match (person, agent) {
        (Some(person), Some(agent)) if !blocked => Some(PushRoomKind::Direct { person, agent }),
        _ => None,
    })
}
