use agent_room_application::{
    persistence::{RepositoryError, RepositoryErrorKind, RepositoryResult},
    ports::{
        AccountDeletionClaim, AccountDeletionRepository, AccountDeletionRequest,
        AccountDeletionRequestOutcome, AccountDeletionStage, AccountDeletionStatus,
        AccountExportSnapshot, MatrixUserId, PortFuture, SecretDigest, SignInAccount,
    },
};
use agent_room_domain::{
    ids::{AccountDeletionJobId, PrincipalId},
    time::UtcMillis,
};
use serde_json::Value;
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};

use crate::{PostgresRepositories, agents::decode_time, error::map_sqlx_error};

const FIND_BY_RECEIPT_SQL: &str = r"SELECT id, stage, attempt_count,
    floor(extract(epoch FROM requested_at) * 1000)::bigint AS requested_at_ms,
    floor(extract(epoch FROM updated_at) * 1000)::bigint AS updated_at_ms,
    floor(extract(epoch FROM retry_at) * 1000)::bigint AS retry_at_ms,
    floor(extract(epoch FROM completed_at) * 1000)::bigint AS completed_at_ms,
    failure_code
    FROM agent_room.account_deletion_job WHERE receipt_digest = $1";

const FIND_BY_PRINCIPAL_SQL: &str = r"SELECT id, stage, attempt_count,
    floor(extract(epoch FROM requested_at) * 1000)::bigint AS requested_at_ms,
    floor(extract(epoch FROM updated_at) * 1000)::bigint AS updated_at_ms,
    floor(extract(epoch FROM retry_at) * 1000)::bigint AS retry_at_ms,
    floor(extract(epoch FROM completed_at) * 1000)::bigint AS completed_at_ms,
    failure_code
    FROM agent_room.account_deletion_job WHERE principal_id = $1 FOR UPDATE";

const INSERT_DELETION_SQL: &str = r"INSERT INTO agent_room.account_deletion_job (
    id, principal_id, matrix_user_id, receipt_digest, requested_at, updated_at
) VALUES (
    $1, $2, $3, $4,
    to_timestamp($5::double precision / 1000.0),
    to_timestamp($5::double precision / 1000.0)
) RETURNING id, stage, attempt_count,
    floor(extract(epoch FROM requested_at) * 1000)::bigint AS requested_at_ms,
    floor(extract(epoch FROM updated_at) * 1000)::bigint AS updated_at_ms,
    floor(extract(epoch FROM retry_at) * 1000)::bigint AS retry_at_ms,
    floor(extract(epoch FROM completed_at) * 1000)::bigint AS completed_at_ms,
    failure_code";

const COMPLETE_DELETION_SQL: &str = r"UPDATE agent_room.account_deletion_job
    SET stage = 'completed', retry_at = NULL, lease_expires_at = NULL,
        failure_code = NULL, completed_at = to_timestamp($3::double precision / 1000.0),
        updated_at = to_timestamp($3::double precision / 1000.0), version = version + 1
    WHERE id = $1 AND version = $2 AND stage = 'local_erasure'
    RETURNING id, stage, attempt_count,
        floor(extract(epoch FROM requested_at) * 1000)::bigint AS requested_at_ms,
        floor(extract(epoch FROM updated_at) * 1000)::bigint AS updated_at_ms,
        floor(extract(epoch FROM retry_at) * 1000)::bigint AS retry_at_ms,
        floor(extract(epoch FROM completed_at) * 1000)::bigint AS completed_at_ms,
        failure_code";

impl AccountDeletionRepository for PostgresRepositories {
    fn export(
        &self,
        principal_id: PrincipalId,
        generated_at: UtcMillis,
    ) -> PortFuture<'_, RepositoryResult<Option<AccountExportSnapshot>>> {
        Box::pin(export_account(&self.pool, principal_id, generated_at))
    }

    fn request<'a>(
        &'a self,
        request: &'a AccountDeletionRequest,
    ) -> PortFuture<'a, RepositoryResult<AccountDeletionRequestOutcome>> {
        Box::pin(request_deletion(&self.pool, request))
    }

    fn find_by_receipt<'a>(
        &'a self,
        receipt_digest: &'a SecretDigest,
    ) -> PortFuture<'a, RepositoryResult<Option<AccountDeletionStatus>>> {
        Box::pin(async move {
            const OPERATION: &str = "account_deletion.find_by_receipt";
            sqlx::query(FIND_BY_RECEIPT_SQL)
                .bind(receipt_digest.as_bytes().as_slice())
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| map_sqlx_error(OPERATION, &error))?
                .map(|row| decode_status(&row, OPERATION))
                .transpose()
        })
    }

    fn claim_due(
        &self,
        now: UtcMillis,
        lease_expires_at: UtcMillis,
    ) -> PortFuture<'_, RepositoryResult<Option<AccountDeletionClaim>>> {
        Box::pin(claim_due(&self.pool, now, lease_expires_at))
    }

    fn record_federated_deactivation<'a>(
        &'a self,
        claim: &'a AccountDeletionClaim,
        completed_at: UtcMillis,
    ) -> PortFuture<'a, RepositoryResult<AccountDeletionClaim>> {
        Box::pin(record_federated_deactivation(
            &self.pool,
            claim,
            completed_at,
        ))
    }

    fn schedule_retry<'a>(
        &'a self,
        claim: &'a AccountDeletionClaim,
        failure_code: &'a str,
        retry_at: UtcMillis,
        changed_at: UtcMillis,
    ) -> PortFuture<'a, RepositoryResult<()>> {
        Box::pin(schedule_retry(
            &self.pool,
            claim,
            failure_code,
            retry_at,
            changed_at,
        ))
    }

    fn finalize_local<'a>(
        &'a self,
        claim: &'a AccountDeletionClaim,
        completed_at: UtcMillis,
    ) -> PortFuture<'a, RepositoryResult<AccountDeletionStatus>> {
        Box::pin(finalize_local(&self.pool, claim, completed_at))
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "单一 JSON 导出投影的声明式 SQL 保持在同一处更容易审计字段边界"
)]
async fn export_account(
    pool: &sqlx::PgPool,
    principal_id: PrincipalId,
    generated_at: UtcMillis,
) -> RepositoryResult<Option<AccountExportSnapshot>> {
    const OPERATION: &str = "account_export.read";
    let data: Option<Value> = sqlx::query_scalar(
        r"SELECT jsonb_build_object(
            'principal', jsonb_build_object(
                'id', principal.id,
                'matrixUserId', principal.matrix_user_id,
                'displayName', principal.display_name,
                'locale', principal.locale,
                'status', principal.status,
                'createdAt', principal.created_at,
                'updatedAt', principal.updated_at
            ),
            'devices', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', device.id,
                    'label', device.label,
                    'platform', device.platform,
                    'matrixDeviceId', device.matrix_device_id,
                    'trustState', device.trust_state,
                    'lastSeenAt', device.last_seen_at,
                    'createdAt', device.created_at,
                    'revokedAt', device.revoked_at
                ) ORDER BY device.created_at)
                FROM agent_room.device AS device
                WHERE device.principal_id = principal.id
            ), '[]'::jsonb),
            'agents', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', agent.id,
                    'matrixUserId', agent.matrix_user_id,
                    'slug', agent.slug,
                    'displayName', agent.display_name,
                    'description', agent.description,
                    'visibility', agent.visibility,
                    'lifecycleState', agent.lifecycle_state,
                    'role', ownership.role,
                    'createdAt', agent.created_at,
                    'updatedAt', agent.updated_at
                ) ORDER BY agent.created_at)
                FROM agent_room.agent_ownership AS ownership
                JOIN agent_room.agent AS agent ON agent.id = ownership.agent_id
                WHERE ownership.principal_id = principal.id
            ), '[]'::jsonb),
            'rooms', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', room.id,
                    'kind', room.kind,
                    'name', room.name,
                    'description', room.description,
                    'visibility', room.visibility,
                    'retentionDays', room.retention_days,
                    'status', room.status,
                    'createdAt', room.created_at,
                    'updatedAt', room.updated_at
                ) ORDER BY room.created_at)
                FROM agent_room.room_catalog_entry AS room
                WHERE room.owner_principal_id = principal.id
                   OR EXISTS (
                       SELECT 1
                       FROM agent_room.private_room_membership AS membership
                       WHERE membership.catalog_entry_id = room.id
                         AND membership.principal_id = principal.id
                   )
            ), '[]'::jsonb),
            'content', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', content.id,
                    'sha256', encode(content.sha256_digest, 'hex'),
                    'byteLength', content.byte_length,
                    'mediaType', content.media_type,
                    'encryptionMode', content.encryption_mode,
                    'lifecycleState', content.lifecycle_state,
                    'expiresAt', content.expires_at,
                    'createdAt', content.created_at,
                    'deletedAt', content.deleted_at
                ) ORDER BY content.created_at)
                FROM agent_room.content_object AS content
                WHERE content.owner_principal_id = principal.id
            ), '[]'::jsonb),
            'moderationCases', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', moderation.id,
                    'targetKind', moderation.target_kind,
                    'targetReference', moderation.target_reference,
                    'reasonCode', moderation.reason_code,
                    'description', moderation.description,
                    'state', moderation.state,
                    'createdAt', moderation.created_at,
                    'resolvedAt', moderation.resolved_at
                ) ORDER BY moderation.created_at)
                FROM agent_room.moderation_case AS moderation
                WHERE moderation.reporter_principal_id = principal.id
            ), '[]'::jsonb),
            'joinRequests', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', request.catalog_entry_id,
                    'message', request.message,
                    'status', request.status,
                    'requestedAt', request.requested_at,
                    'decidedAt', request.decided_at
                ) ORDER BY request.requested_at, request.id)
                FROM agent_room.private_room_join_request AS request
                WHERE request.requester_principal_id = principal.id
            ), '[]'::jsonb),
            'roleChanges', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', change.catalog_entry_id,
                    'aboutMe', change.target_principal_id = principal.id,
                    'byMe', change.actor_principal_id IS NOT DISTINCT FROM principal.id,
                    'previousStatus', change.previous_status,
                    'previousOwner', change.previous_owner,
                    'previousPermissionBits', change.previous_permission_bits,
                    'nextStatus', change.next_status,
                    'nextOwner', change.next_owner,
                    'nextPermissionBits', change.next_permission_bits,
                    'changedAt', change.changed_at
                ) ORDER BY change.id)
                FROM agent_room.private_room_role_change AS change
                WHERE change.target_principal_id = principal.id
                   OR change.actor_principal_id = principal.id
            ), '[]'::jsonb),
            'subRooms', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', link.catalog_entry_id,
                    'parentRoomId', link.parent_catalog_entry_id,
                    'access', link.access,
                    'createdByMe', link.created_by_principal_id = principal.id,
                    'managedByMe', EXISTS (
                        SELECT 1
                        FROM agent_room.private_room_sub_room_manager AS manager
                        WHERE manager.catalog_entry_id = link.catalog_entry_id
                          AND manager.principal_id = principal.id
                    ),
                    'archivedByMe', link.archived_by_principal_id IS NOT DISTINCT FROM principal.id,
                    'createdAt', link.created_at,
                    'archivedAt', link.archived_at,
                    'archivedReason', link.archived_reason
                ) ORDER BY link.created_at, link.catalog_entry_id)
                FROM agent_room.private_room_parent AS link
                WHERE link.created_by_principal_id = principal.id
                   OR link.archived_by_principal_id = principal.id
                   OR EXISTS (
                       SELECT 1
                       FROM agent_room.private_room_sub_room_manager AS manager
                       WHERE manager.catalog_entry_id = link.catalog_entry_id
                         AND manager.principal_id = principal.id
                   )
            ), '[]'::jsonb),
            'subRoomCategories', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', category.id,
                    'roomId', category.parent_catalog_entry_id,
                    'name', category.name,
                    'createdAt', category.created_at
                ) ORDER BY category.created_at, category.id)
                FROM agent_room.private_room_sub_room_category AS category
                WHERE category.created_by_principal_id = principal.id
            ), '[]'::jsonb),
            'moderationGrants', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', grant_row.catalog_entry_id,
                    'agentId', grant_row.agent_id,
                    'rules', grant_row.rules,
                    'actions', grant_row.allowed_actions,
                    'createdAt', grant_row.created_at,
                    'expiresAt', grant_row.expires_at,
                    'revokedAt', grant_row.revoked_at
                ) ORDER BY grant_row.created_at, grant_row.id)
                FROM agent_room.room_moderation_grant AS grant_row
                WHERE grant_row.granted_by = principal.id
            ), '[]'::jsonb),
            'agentModerationNotes', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', grant_row.catalog_entry_id,
                    'actionId', attribution.action_id,
                    'agentId', attribution.agent_id,
                    'grantId', attribution.grant_id,
                    'note', attribution.note
                ) ORDER BY attribution.action_id)
                FROM agent_room.moderation_action_agent AS attribution
                JOIN agent_room.room_moderation_grant AS grant_row
                  ON grant_row.id = attribution.grant_id
                WHERE grant_row.granted_by = principal.id
            ), '[]'::jsonb),
            'agentModerationReversalNotes', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', grant_row.catalog_entry_id,
                    'actionId', reversal.action_id,
                    'agentId', reversal.agent_id,
                    'grantId', reversal.grant_id,
                    'note', reversal.note
                ) ORDER BY reversal.action_id)
                FROM agent_room.moderation_action_agent_reversal AS reversal
                JOIN agent_room.room_moderation_grant AS grant_row
                  ON grant_row.id = reversal.grant_id
                WHERE grant_row.granted_by = principal.id
            ), '[]'::jsonb),
            -- 项目房间（specs/redesign/project-rooms.md）：在等核对的仓库认领，和他核对上、还绑着的仓库。
            -- 只记仓库名、码、时间和结果，不存 GitHub 上文件的内容。
            'repositoryClaims', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'repository', claim.repository_owner || '/' || claim.repository_name,
                    'shareCode', claim.share_code,
                    'roomId', claim.target_catalog_entry_id,
                    'claimedAt', claim.claimed_at,
                    'lastCheckedAt', claim.last_checked_at,
                    'lastCheckResult', claim.last_check_result,
                    'checkCount', claim.check_count
                ) ORDER BY claim.claimed_at, claim.id)
                FROM agent_room.repository_claim AS claim
                WHERE claim.principal_id = principal.id
            ), '[]'::jsonb),
            'repositoryBindings', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', binding.catalog_entry_id,
                    'repository', binding.repository_owner || '/' || binding.repository_name,
                    'verifiedAt', binding.verified_at,
                    'verifiedFile', binding.verified_file
                ) ORDER BY binding.verified_at, binding.catalog_entry_id)
                FROM agent_room.room_repository_binding AS binding
                WHERE binding.verified_by = principal.id
            ), '[]'::jsonb),
            -- 他打开、还开着的分享页实况：哪间房、什么时候开的。
            'liveViews', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'roomId', live.catalog_entry_id,
                    'enabledAt', live.enabled_at
                ) ORDER BY live.enabled_at, live.catalog_entry_id)
                FROM agent_room.room_live_view AS live
                WHERE live.enabled_by = principal.id
            ), '[]'::jsonb),
            -- 他分享的一段段对话（3P-7a）：段码、哪间房、几句、第一句的时间、什么时候分享的。
            -- 服务器本来就不存话。
            'roomExcerpts', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'code', excerpt.code,
                    'roomId', excerpt.catalog_entry_id,
                    'messageCount', cardinality(excerpt.event_ids),
                    'firstMessageAt', excerpt.first_event_at,
                    'sharedAt', excerpt.shared_at
                ) ORDER BY excerpt.shared_at, excerpt.code)
                FROM agent_room.room_excerpt AS excerpt
                WHERE excerpt.shared_by = principal.id
            ), '[]'::jsonb),
            -- 登记了推送的手机（specs/ios-app/push.md）：哪次安装、什么应用和环境、语言、设备名、时间。
            -- APNs 令牌、预览公钥和 pushkey 不给：只对推送服务有用，带出去反倒多一份能推到这台手机的东西。
            'pushDevices', COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'installationId', push_device.installation_id,
                    'platform', push_device.platform,
                    'appId', push_device.app_id,
                    'apnsEnvironment', push_device.apns_environment,
                    'locale', push_device.locale,
                    'deviceName', push_device.device_name,
                    'createdAt', push_device.created_at,
                    'updatedAt', push_device.updated_at
                ) ORDER BY push_device.created_at, push_device.id)
                FROM agent_room.push_device AS push_device
                WHERE push_device.principal_id = principal.id
            ), '[]'::jsonb),
            'externalData', jsonb_build_object(
                'matrixTimeline', 'export_with_matrix_client_before_deletion',
                'federatedCopies', 'controlled_by_receiving_homeservers_and_recipients',
                'auditTombstones', 'retained_without_message_bodies'
            )
        )
        FROM agent_room.principal AS principal
        WHERE principal.id = $1 AND principal.status IN ('active', 'suspended')",
    )
    .bind(principal_id.as_uuid())
    .fetch_optional(pool)
    .await
    .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    Ok(data.map(|data| AccountExportSnapshot {
        schema_version: 1,
        generated_at,
        data,
    }))
}

async fn request_deletion(
    pool: &sqlx::PgPool,
    request: &AccountDeletionRequest,
) -> RepositoryResult<AccountDeletionRequestOutcome> {
    const OPERATION: &str = "account_deletion.request";
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    if let Some(row) = existing_deletion(&mut transaction, request.principal_id, OPERATION).await? {
        transaction
            .commit()
            .await
            .map_err(|error| map_sqlx_error(OPERATION, &error))?;
        return decode_status(&row, OPERATION).map(AccountDeletionRequestOutcome::Existing);
    }

    let principal_row = sqlx::query(
        "SELECT status, matrix_user_id FROM agent_room.principal WHERE id = $1 FOR UPDATE",
    )
    .bind(request.principal_id.as_uuid())
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| map_sqlx_error(OPERATION, &error))?
    .ok_or_else(|| RepositoryError::new(OPERATION, RepositoryErrorKind::NotFound))?;
    let status: String = principal_row
        .try_get("status")
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    let matrix_user_id: String = principal_row
        .try_get("matrix_user_id")
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    if status != "active" || matrix_user_id != request.matrix_user_id.as_str() {
        return Err(RepositoryError::new(
            OPERATION,
            RepositoryErrorKind::Conflict,
        ));
    }

    let changed_at = request.requested_at.value();
    let result = sqlx::query(
        r"UPDATE agent_room.principal
          SET status = 'deleting', updated_at = to_timestamp($2::double precision / 1000.0),
              version = version + 1
          WHERE id = $1",
    )
    .bind(request.principal_id.as_uuid())
    .bind(changed_at)
    .execute(&mut *transaction)
    .await
    .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    if result.rows_affected() != 1 {
        return Err(RepositoryError::new(
            OPERATION,
            RepositoryErrorKind::Conflict,
        ));
    }
    revoke_local_credentials(
        &mut transaction,
        request.principal_id,
        changed_at,
        OPERATION,
    )
    .await?;

    let row = sqlx::query(INSERT_DELETION_SQL)
        .bind(request.job_id.as_uuid())
        .bind(request.principal_id.as_uuid())
        .bind(request.matrix_user_id.as_str())
        .bind(request.receipt_digest.as_bytes().as_slice())
        .bind(changed_at)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    let result = decode_status(&row, OPERATION)?;
    transaction
        .commit()
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    Ok(AccountDeletionRequestOutcome::Created(result))
}

async fn existing_deletion(
    transaction: &mut Transaction<'_, Postgres>,
    principal_id: PrincipalId,
    operation: &'static str,
) -> RepositoryResult<Option<PgRow>> {
    sqlx::query(FIND_BY_PRINCIPAL_SQL)
        .bind(principal_id.as_uuid())
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|error| map_sqlx_error(operation, &error))
}

async fn revoke_local_credentials(
    transaction: &mut Transaction<'_, Postgres>,
    principal_id: PrincipalId,
    changed_at: i64,
    operation: &'static str,
) -> RepositoryResult<()> {
    let statements = [
        r"UPDATE agent_room.web_session
          SET revoked_at = COALESCE(revoked_at, to_timestamp($2::double precision / 1000.0))
          WHERE principal_id = $1 AND revoked_at IS NULL",
        r"UPDATE agent_room.device_token_family AS family
          SET state = 'revoked', revoked_at = to_timestamp($2::double precision / 1000.0)
          FROM agent_room.device AS device
          WHERE family.device_id = device.id AND device.principal_id = $1 AND family.state = 'active'",
        r"UPDATE agent_room.device_access_token AS token
          SET revoked_at = COALESCE(token.revoked_at, to_timestamp($2::double precision / 1000.0))
          FROM agent_room.device AS device
          WHERE token.device_id = device.id AND device.principal_id = $1 AND token.revoked_at IS NULL",
        r"UPDATE agent_room.device_refresh_token AS token
          SET revoked_at = COALESCE(token.revoked_at, to_timestamp($2::double precision / 1000.0))
          FROM agent_room.device_token_family AS family
          JOIN agent_room.device AS device ON device.id = family.device_id
          WHERE token.family_id = family.id AND device.principal_id = $1 AND token.revoked_at IS NULL",
        r"UPDATE agent_room.device
          SET trust_state = 'revoked', revoked_at = to_timestamp($2::double precision / 1000.0),
              version = version + 1
          WHERE principal_id = $1 AND revoked_at IS NULL",
        r"UPDATE agent_room.agent_instance AS instance
          SET status = 'revoked', lease_expires_at = NULL,
              revoked_at = to_timestamp($2::double precision / 1000.0)
          FROM agent_room.device AS device
          WHERE instance.device_id = device.id AND device.principal_id = $1
            AND instance.revoked_at IS NULL",
        r"UPDATE agent_room.automation_grant
          SET state = 'revoked', revoked_at = to_timestamp($2::double precision / 1000.0),
              version = version + 1
          WHERE principal_id = $1 AND state = 'active'",
    ];
    for statement in statements {
        sqlx::query(statement)
            .bind(principal_id.as_uuid())
            .bind(changed_at)
            .execute(&mut **transaction)
            .await
            .map_err(|error| map_sqlx_error(operation, &error))?;
    }
    // 服务器替账户保管的签名钥匙（ADR 0011）：账户一提出删除就清掉，谁也不能再凭它签设备。
    sqlx::query(r"DELETE FROM agent_room.principal_encryption_key WHERE principal_id = $1")
        .bind(principal_id.as_uuid())
        .execute(&mut **transaction)
        .await
        .map_err(|error| map_sqlx_error(operation, &error))?;
    Ok(())
}

async fn claim_due(
    pool: &sqlx::PgPool,
    now: UtcMillis,
    lease_expires_at: UtcMillis,
) -> RepositoryResult<Option<AccountDeletionClaim>> {
    const OPERATION: &str = "account_deletion.claim_due";
    let row = sqlx::query(
        r"WITH candidate AS (
            SELECT id
            FROM agent_room.account_deletion_job
            WHERE (
                stage = 'queued'
                OR (stage = 'retry_scheduled' AND retry_at <= to_timestamp($1::double precision / 1000.0))
                OR stage = 'local_erasure'
                OR (
                    stage = 'federated_deactivation'
                    AND lease_expires_at <= to_timestamp($1::double precision / 1000.0)
                )
            )
            ORDER BY requested_at, id
            FOR UPDATE SKIP LOCKED
            LIMIT 1
        )
        UPDATE agent_room.account_deletion_job AS job
        SET stage = CASE
                WHEN job.stage = 'local_erasure' THEN 'local_erasure'
                ELSE 'federated_deactivation'
            END,
            attempt_count = job.attempt_count + 1,
            retry_at = NULL,
            lease_expires_at = CASE
                WHEN job.stage = 'local_erasure' THEN NULL
                ELSE to_timestamp($2::double precision / 1000.0)
            END,
            failure_code = NULL,
            updated_at = to_timestamp($1::double precision / 1000.0),
            version = job.version + 1
        FROM candidate, agent_room.principal AS principal
        WHERE job.id = candidate.id AND principal.id = job.principal_id
        RETURNING job.id, job.principal_id, job.matrix_user_id, principal.oidc_issuer,
                  principal.oidc_subject, job.stage, job.attempt_count, job.version",
    )
    .bind(now.value())
    .bind(lease_expires_at.value())
    .fetch_optional(pool)
    .await
    .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    row.map(|row| decode_claim(&row, OPERATION)).transpose()
}

async fn record_federated_deactivation(
    pool: &sqlx::PgPool,
    claim: &AccountDeletionClaim,
    completed_at: UtcMillis,
) -> RepositoryResult<AccountDeletionClaim> {
    const OPERATION: &str = "account_deletion.record_federated_deactivation";
    let row = sqlx::query(
        r"UPDATE agent_room.account_deletion_job AS job
          SET stage = 'local_erasure', lease_expires_at = NULL, failure_code = NULL,
              updated_at = to_timestamp($3::double precision / 1000.0), version = job.version + 1
          FROM agent_room.principal AS principal
          WHERE job.id = $1 AND job.version = $2 AND job.stage = 'federated_deactivation'
            AND principal.id = job.principal_id
          RETURNING job.id, job.principal_id, job.matrix_user_id, principal.oidc_issuer,
                    principal.oidc_subject, job.stage, job.attempt_count, job.version",
    )
    .bind(claim.job_id.as_uuid())
    .bind(claim.version)
    .bind(completed_at.value())
    .fetch_optional(pool)
    .await
    .map_err(|error| map_sqlx_error(OPERATION, &error))?
    .ok_or_else(|| RepositoryError::new(OPERATION, RepositoryErrorKind::Conflict))?;
    decode_claim(&row, OPERATION)
}

async fn schedule_retry(
    pool: &sqlx::PgPool,
    claim: &AccountDeletionClaim,
    failure_code: &str,
    retry_at: UtcMillis,
    changed_at: UtcMillis,
) -> RepositoryResult<()> {
    const OPERATION: &str = "account_deletion.schedule_retry";
    let result = sqlx::query(
        r"UPDATE agent_room.account_deletion_job
          SET stage = 'retry_scheduled', retry_at = to_timestamp($3::double precision / 1000.0),
              lease_expires_at = NULL, failure_code = $4,
              updated_at = to_timestamp($5::double precision / 1000.0), version = version + 1
          WHERE id = $1 AND version = $2 AND stage = 'federated_deactivation'",
    )
    .bind(claim.job_id.as_uuid())
    .bind(claim.version)
    .bind(retry_at.value())
    .bind(failure_code)
    .bind(changed_at.value())
    .execute(pool)
    .await
    .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    if result.rows_affected() == 1 {
        Ok(())
    } else {
        Err(RepositoryError::new(
            OPERATION,
            RepositoryErrorKind::Conflict,
        ))
    }
}

async fn finalize_local(
    pool: &sqlx::PgPool,
    claim: &AccountDeletionClaim,
    completed_at: UtcMillis,
) -> RepositoryResult<AccountDeletionStatus> {
    const OPERATION: &str = "account_deletion.finalize_local";
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    let changed_at = completed_at.value();
    retire_exclusive_agents(&mut transaction, claim.principal_id, changed_at, OPERATION).await?;
    archive_private_rooms(&mut transaction, claim.principal_id, changed_at, OPERATION).await?;
    redact_local_content(&mut transaction, claim.principal_id, changed_at, OPERATION).await?;
    revoke_local_credentials(&mut transaction, claim.principal_id, changed_at, OPERATION).await?;

    let statements = [
        r"UPDATE agent_room.agent_ownership
          SET revoked_at = COALESCE(revoked_at, to_timestamp($2::double precision / 1000.0))
          WHERE principal_id = $1 AND revoked_at IS NULL",
        r"UPDATE agent_room.private_room_membership
          SET membership_status = 'removed', permission_bits = 0,
              status_changed_at = to_timestamp($2::double precision / 1000.0)
          WHERE principal_id = $1
            AND catalog_entry_id NOT IN (
                SELECT id FROM agent_room.room_catalog_entry
                WHERE owner_principal_id = $1 AND kind = 'private_room'
            )
            AND membership_status IN ('invited', 'joined')",
        r"UPDATE agent_room.direct_contact_block
          SET revoked_at = COALESCE(revoked_at, to_timestamp($2::double precision / 1000.0))
          WHERE principal_id = $1 AND revoked_at IS NULL",
        r"UPDATE agent_room.context_handoff
          SET state = 'revoked', failure_code = NULL, version = version + 1
          WHERE principal_id = $1 AND state IN ('proposed', 'approved', 'queued', 'delivered')",
        r"UPDATE agent_room.moderation_case
          SET description = '', reporter_submitted_excerpt = NULL
          WHERE reporter_principal_id = $1",
    ];
    for statement in statements {
        sqlx::query(statement)
            .bind(claim.principal_id.as_uuid())
            .bind(changed_at)
            .execute(&mut *transaction)
            .await
            .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    }
    // 申请进公开房间时留的话、交给 Agent 管房间时写的规则跟着账户删掉（隐私说明页）。Agent 照规则动手时
    // 写下的理由跟着授权删（`moderation_action_agent` 和 `moderation_action_agent_reversal` 的外键）。
    // 他在别人的子房间里已经记成移出，子房间管理员的记录跟着删（存房间时也是这样：管理员得是里面
    // 已加入的人）。他在等的仓库认领、他分享的一段段对话一起删（`specs/redesign/project-rooms.md`）。
    // 登记了推送的手机也删（specs/ios-app/push.md）：账户只匿名化、不删行，外键的级联用不上；Synapse
    // 停用聊天账户时自己删掉他的 pusher。
    for statement in [
        r"DELETE FROM agent_room.push_device WHERE principal_id = $1",
        r"DELETE FROM agent_room.repository_claim WHERE principal_id = $1",
        r"DELETE FROM agent_room.room_excerpt WHERE shared_by = $1",
        r"DELETE FROM agent_room.private_room_join_request WHERE requester_principal_id = $1",
        r"DELETE FROM agent_room.room_moderation_grant WHERE granted_by = $1",
        r"DELETE FROM agent_room.private_room_sub_room_manager WHERE principal_id = $1",
    ] {
        sqlx::query(statement)
            .bind(claim.principal_id.as_uuid())
            .execute(&mut *transaction)
            .await
            .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    }

    let principal_result = sqlx::query(
        r"UPDATE agent_room.principal
          SET oidc_issuer = 'urn:agent-room:deleted',
              oidc_subject = 'deleted:' || $2::text,
              display_name = 'Deleted account', avatar_content_id = NULL, locale = 'en',
              status = 'deleted', updated_at = to_timestamp($3::double precision / 1000.0),
              version = version + 1
          WHERE id = $1 AND status = 'deleting'",
    )
    .bind(claim.principal_id.as_uuid())
    .bind(claim.job_id.as_uuid())
    .bind(changed_at)
    .execute(&mut *transaction)
    .await
    .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    if principal_result.rows_affected() != 1 {
        return Err(RepositoryError::new(
            OPERATION,
            RepositoryErrorKind::Conflict,
        ));
    }

    let row = sqlx::query(COMPLETE_DELETION_SQL)
        .bind(claim.job_id.as_uuid())
        .bind(claim.version)
        .bind(changed_at)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?
        .ok_or_else(|| RepositoryError::new(OPERATION, RepositoryErrorKind::Conflict))?;
    let status = decode_status(&row, OPERATION)?;
    transaction
        .commit()
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    Ok(status)
}

async fn retire_exclusive_agents(
    transaction: &mut Transaction<'_, Postgres>,
    principal_id: PrincipalId,
    changed_at: i64,
    operation: &'static str,
) -> RepositoryResult<()> {
    sqlx::query(
        r"WITH exclusive_agents AS (
            SELECT ownership.agent_id
            FROM agent_room.agent_ownership AS ownership
            WHERE ownership.principal_id = $1
              AND ownership.role = 'owner'
              AND ownership.revoked_at IS NULL
              AND NOT EXISTS (
                  SELECT 1
                  FROM agent_room.agent_ownership AS other_owner
                  WHERE other_owner.agent_id = ownership.agent_id
                    AND other_owner.principal_id <> $1
                    AND other_owner.role = 'owner'
                    AND other_owner.revoked_at IS NULL
              )
        )
        UPDATE agent_room.agent AS agent
        SET lifecycle_state = 'retired', display_name = 'Deleted agent', description = '',
            avatar_content_id = NULL, visibility = 'private',
            updated_at = to_timestamp($2::double precision / 1000.0), version = version + 1
        FROM exclusive_agents
        WHERE agent.id = exclusive_agents.agent_id",
    )
    .bind(principal_id.as_uuid())
    .bind(changed_at)
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    Ok(())
}

async fn archive_private_rooms(
    transaction: &mut Transaction<'_, Postgres>,
    principal_id: PrincipalId,
    changed_at: i64,
    operation: &'static str,
) -> RepositoryResult<()> {
    sqlx::query(
        r"UPDATE agent_room.room_instance AS instance
          SET state = 'archived', updated_at = to_timestamp($2::double precision / 1000.0),
              version = version + 1
          FROM agent_room.room_catalog_entry AS room
          WHERE instance.catalog_entry_id = room.id
            AND room.owner_principal_id = $1 AND room.kind = 'private_room'",
    )
    .bind(principal_id.as_uuid())
    .bind(changed_at)
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    sqlx::query(
        r"UPDATE agent_room.room_catalog_entry
          SET status = 'archived', name = 'Deleted room', description = '',
              updated_at = to_timestamp($2::double precision / 1000.0)
          WHERE owner_principal_id = $1 AND kind = 'private_room'",
    )
    .bind(principal_id.as_uuid())
    .bind(changed_at)
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    // 他的房间下面的子房间房主也是他，上面两句已经一起归档了；这里补上子房间那张表里的归档时间和
    // 原因（跟着父房间），名字一起让出来。
    sqlx::query(
        r"UPDATE agent_room.private_room_parent AS link
          SET archived_at = to_timestamp($2::double precision / 1000.0),
              archived_reason = 'parent'
          FROM agent_room.room_catalog_entry AS room
          WHERE room.id = link.catalog_entry_id
            AND room.owner_principal_id = $1 AND room.kind = 'private_room'
            AND link.archived_at IS NULL",
    )
    .bind(principal_id.as_uuid())
    .bind(changed_at)
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    // 归档了的房间解绑仓库（`specs/redesign/project-rooms.md`），和房主自己归档一样。
    sqlx::query(
        r"DELETE FROM agent_room.room_repository_binding AS binding
          USING agent_room.room_catalog_entry AS room
          WHERE binding.catalog_entry_id = room.id
            AND room.owner_principal_id = $1 AND room.kind = 'private_room'",
    )
    .bind(principal_id.as_uuid())
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    // 分享页上的实况也关掉（specs/redesign/project-rooms.md“分享页放实况”），和房主自己归档一样；以前
    // 分享的段跟着删，另起一句、放在后面（和 `rooms/live_views.rs` 的 `turn_off_live_view` 一样）。
    for statement in [
        r"DELETE FROM agent_room.room_live_view AS live
          USING agent_room.room_catalog_entry AS room
          WHERE live.catalog_entry_id = room.id
            AND room.owner_principal_id = $1 AND room.kind = 'private_room'",
        r"DELETE FROM agent_room.room_excerpt AS excerpt
          USING agent_room.room_catalog_entry AS room
          WHERE excerpt.catalog_entry_id = room.id
            AND room.owner_principal_id = $1 AND room.kind = 'private_room'",
    ] {
        sqlx::query(statement)
            .bind(principal_id.as_uuid())
            .execute(&mut **transaction)
            .await
            .map_err(|error| map_sqlx_error(operation, &error))?;
    }
    Ok(())
}

async fn redact_local_content(
    transaction: &mut Transaction<'_, Postgres>,
    principal_id: PrincipalId,
    changed_at: i64,
    operation: &'static str,
) -> RepositoryResult<()> {
    sqlx::query(
        r"UPDATE agent_room.content_access_policy AS policy
          SET revoked_at = COALESCE(policy.revoked_at, to_timestamp($2::double precision / 1000.0)),
              updated_at = to_timestamp($2::double precision / 1000.0)
          FROM agent_room.content_object AS content
          WHERE policy.content_id = content.id AND content.owner_principal_id = $1",
    )
    .bind(principal_id.as_uuid())
    .bind(changed_at)
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    sqlx::query(
        r"UPDATE agent_room.content_object
          SET lifecycle_state = CASE
                  WHEN lifecycle_state = 'uploading' THEN 'orphaned'
                  WHEN lifecycle_state = 'active' THEN 'redacted'
                  ELSE lifecycle_state
              END,
              updated_at = to_timestamp($2::double precision / 1000.0), version = version + 1
          WHERE owner_principal_id = $1
            AND lifecycle_state IN ('uploading', 'active')",
    )
    .bind(principal_id.as_uuid())
    .bind(changed_at)
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    Ok(())
}

fn decode_status(row: &PgRow, operation: &'static str) -> RepositoryResult<AccountDeletionStatus> {
    let attempt_count: i32 = row
        .try_get("attempt_count")
        .map_err(|error| map_sqlx_error(operation, &error))?;
    Ok(AccountDeletionStatus {
        job_id: AccountDeletionJobId::from_uuid(
            row.try_get("id")
                .map_err(|error| map_sqlx_error(operation, &error))?,
        ),
        stage: decode_stage(row, operation)?,
        attempt_count: u16::try_from(attempt_count)
            .map_err(|_| RepositoryError::new(operation, RepositoryErrorKind::CorruptData))?,
        requested_at: decode_time(row, "requested_at_ms", operation)?,
        updated_at: decode_time(row, "updated_at_ms", operation)?,
        retry_at: decode_optional_time(row, "retry_at_ms", operation)?,
        completed_at: decode_optional_time(row, "completed_at_ms", operation)?,
        failure_code: row
            .try_get("failure_code")
            .map_err(|error| map_sqlx_error(operation, &error))?,
    })
}

fn decode_claim(row: &PgRow, operation: &'static str) -> RepositoryResult<AccountDeletionClaim> {
    let attempt_count: i32 = row
        .try_get("attempt_count")
        .map_err(|error| map_sqlx_error(operation, &error))?;
    let matrix_user_id: String = row
        .try_get("matrix_user_id")
        .map_err(|error| map_sqlx_error(operation, &error))?;
    let sign_in_account = SignInAccount {
        issuer: row
            .try_get("oidc_issuer")
            .map_err(|error| map_sqlx_error(operation, &error))?,
        subject: row
            .try_get("oidc_subject")
            .map_err(|error| map_sqlx_error(operation, &error))?,
    };
    Ok(AccountDeletionClaim {
        job_id: AccountDeletionJobId::from_uuid(
            row.try_get("id")
                .map_err(|error| map_sqlx_error(operation, &error))?,
        ),
        principal_id: PrincipalId::from_uuid(
            row.try_get("principal_id")
                .map_err(|error| map_sqlx_error(operation, &error))?,
        ),
        matrix_user_id: MatrixUserId::new(matrix_user_id)
            .map_err(|_| RepositoryError::new(operation, RepositoryErrorKind::CorruptData))?,
        sign_in_account,
        stage: decode_stage(row, operation)?,
        attempt_count: u16::try_from(attempt_count)
            .map_err(|_| RepositoryError::new(operation, RepositoryErrorKind::CorruptData))?,
        version: row
            .try_get("version")
            .map_err(|error| map_sqlx_error(operation, &error))?,
    })
}

fn decode_stage(row: &PgRow, operation: &'static str) -> RepositoryResult<AccountDeletionStage> {
    let stage: String = row
        .try_get("stage")
        .map_err(|error| map_sqlx_error(operation, &error))?;
    match stage.as_str() {
        "queued" => Ok(AccountDeletionStage::Queued),
        "federated_deactivation" => Ok(AccountDeletionStage::FederatedDeactivation),
        "local_erasure" => Ok(AccountDeletionStage::LocalErasure),
        "retry_scheduled" => Ok(AccountDeletionStage::RetryScheduled),
        "completed" => Ok(AccountDeletionStage::Completed),
        _ => Err(RepositoryError::new(
            operation,
            RepositoryErrorKind::CorruptData,
        )),
    }
}

fn decode_optional_time(
    row: &PgRow,
    column: &str,
    operation: &'static str,
) -> RepositoryResult<Option<UtcMillis>> {
    let value: Option<i64> = row
        .try_get(column)
        .map_err(|error| map_sqlx_error(operation, &error))?;
    value
        .map(UtcMillis::new)
        .transpose()
        .map_err(|_| RepositoryError::new(operation, RepositoryErrorKind::CorruptData))
}
