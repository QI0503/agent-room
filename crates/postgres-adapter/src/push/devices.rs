//! 推送设备的存取：登记（一次安装、一个 APNs 令牌只留一行）、删，按人和按 `pushkey` 找。

use agent_room_application::{
    persistence::{RepositoryError, RepositoryErrorKind, RepositoryResult},
    ports::{
        PortFuture, PushDeviceRecord, PushDeviceRegistration, PushDeviceSaved, PushDeviceStore,
    },
};
use agent_room_domain::{
    DomainResult,
    ids::{PrincipalId, PushDeviceId, PushInstallationId},
    push::{ApnsEnvironment, ApnsToken, PushDeviceName, PushLocale, PushPreviewKey},
};
use sqlx::{PgPool, Postgres, Transaction, postgres::PgRow};
use uuid::Uuid;

use super::domain_failure;
use crate::{
    PostgresRepositories,
    agents::{corrupt_data, decode_column},
    error::map_sqlx_error,
    transaction::finish,
};

/// 现在只有 iOS 一种（表上的约束也只认它）。
const PLATFORM: &str = "ios";

/// 两次登记同时插同一次安装或同一个令牌时，后提交的撞上唯一约束；整个事务重来一次，
/// 就能锁住先来的那一行、照常沿用或让出。
const SAVE_ATTEMPTS: u8 = 2;

/// 设备连同账户的 Matrix ID：替本人登记 pusher、核对房间成员都按它。
const DEVICE_COLUMNS: &str = r"device.id, device.principal_id, principal.matrix_user_id,
    device.installation_id, device.app_id, device.apns_environment, device.apns_token,
    device.preview_key, device.pushkey, device.locale, device.device_name";

impl PushDeviceStore for PostgresRepositories {
    fn save_push_device(
        &self,
        registration: PushDeviceRegistration,
    ) -> PortFuture<'_, DomainResult<PushDeviceSaved>> {
        Box::pin(async move {
            save_device(self.pool(), &registration)
                .await
                .map_err(|error| domain_failure(&error))
        })
    }

    fn remove_push_device(
        &self,
        principal_id: PrincipalId,
        installation_id: PushInstallationId,
    ) -> PortFuture<'_, DomainResult<Option<PushDeviceRecord>>> {
        Box::pin(async move {
            remove_device(self.pool(), principal_id, installation_id)
                .await
                .map_err(|error| domain_failure(&error))
        })
    }

    fn remove_push_device_by_id(&self, id: PushDeviceId) -> PortFuture<'_, DomainResult<()>> {
        Box::pin(async move {
            const OPERATION: &str = "push_device.remove_by_id";
            sqlx::query("DELETE FROM agent_room.push_device WHERE id = $1")
                .bind(id.as_uuid())
                .execute(self.pool())
                .await
                .map(|_| ())
                .map_err(|error| domain_failure(&map_sqlx_error(OPERATION, &error)))
        })
    }

    fn push_devices_for_users<'a>(
        &'a self,
        matrix_user_ids: &'a [String],
        limit: usize,
    ) -> PortFuture<'a, DomainResult<Vec<PushDeviceRecord>>> {
        Box::pin(async move {
            devices_for_users(self.pool(), matrix_user_ids, limit)
                .await
                .map_err(|error| domain_failure(&error))
        })
    }

    fn push_device_by_pushkey<'a>(
        &'a self,
        pushkey: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<PushDeviceRecord>>> {
        Box::pin(async move {
            device_by_pushkey(self.pool(), pushkey)
                .await
                .map_err(|error| domain_failure(&error))
        })
    }
}

/// 登记一台设备，一个事务做完；和并发的另一次登记撞上（唯一约束、死锁）时整个重来一次。
async fn save_device(
    pool: &PgPool,
    registration: &PushDeviceRegistration,
) -> RepositoryResult<PushDeviceSaved> {
    const OPERATION: &str = "push_device.save";
    let mut attempt = 1;
    loop {
        let mut transaction = pool
            .begin()
            .await
            .map_err(|error| map_sqlx_error(OPERATION, &error))?;
        let result = save_in(&mut transaction, registration, OPERATION).await;
        match finish(transaction, result, OPERATION).await {
            Err(error)
                if error.kind() == RepositoryErrorKind::Conflict && attempt < SAVE_ATTEMPTS =>
            {
                attempt += 1;
            }
            outcome => return outcome,
        }
    }
}

/// 同一个账户、同一次安装、同一个 APNs 环境的那一行原地更新，编号和 `pushkey` 照旧（Synapse 上的
/// pusher 不用换）；同一次安装的别的行（换了账户、换了环境）、同一个令牌的别的行（重装了）都删掉，
/// 交回去让用例删它们的 pusher。
async fn save_in(
    transaction: &mut Transaction<'_, Postgres>,
    registration: &PushDeviceRegistration,
    operation: &'static str,
) -> RepositoryResult<PushDeviceSaved> {
    let matrix_user_id =
        lock_active_principal(transaction, registration.principal_id, operation).await?;
    let (kept, displaced): (Vec<_>, Vec<_>) =
        lock_conflicting(transaction, registration, operation)
            .await?
            .into_iter()
            .partition(|device| {
                device.principal_id == registration.principal_id
                    && device.installation_id == registration.installation_id
                    && device.environment == registration.environment
            });
    // 先删让出来的：沿用的那一行换上新令牌时，不能和它们撞上唯一约束。
    delete_displaced(transaction, &displaced, operation).await?;
    let (id, pushkey) = if let Some(kept) = kept.into_iter().next() {
        update_kept(transaction, kept.id, registration, operation).await?;
        (kept.id, kept.pushkey)
    } else {
        insert_device(transaction, registration, operation).await?;
        (registration.id, registration.pushkey.clone())
    };
    Ok(PushDeviceSaved {
        device: PushDeviceRecord {
            id,
            principal_id: registration.principal_id,
            matrix_user_id,
            installation_id: registration.installation_id,
            app_id: registration.app_id.clone(),
            environment: registration.environment,
            token: registration.token.clone(),
            preview_key: registration.preview_key.clone(),
            pushkey,
            locale: registration.locale.clone(),
            device_name: registration.device_name.clone(),
        },
        displaced,
    })
}

/// 只替还在用的账户登记，回它的 Matrix ID。共享锁和提出删除账户的那一步（`FOR UPDATE`）错开：
/// 删除开始以后就添不进新设备了。
async fn lock_active_principal(
    transaction: &mut Transaction<'_, Postgres>,
    principal_id: PrincipalId,
    operation: &'static str,
) -> RepositoryResult<String> {
    sqlx::query_scalar::<_, String>(
        r"SELECT matrix_user_id FROM agent_room.principal
           WHERE id = $1 AND status = 'active'
           FOR SHARE",
    )
    .bind(principal_id.as_uuid())
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?
    .ok_or_else(|| RepositoryError::new(operation, RepositoryErrorKind::Forbidden))
}

/// 锁住和这次登记冲突的行：同一次安装的，同一个应用、环境下同一个令牌的。按编号的顺序锁，
/// 两次登记交叉时不互相等死。
async fn lock_conflicting(
    transaction: &mut Transaction<'_, Postgres>,
    registration: &PushDeviceRegistration,
    operation: &'static str,
) -> RepositoryResult<Vec<PushDeviceRecord>> {
    let query = format!(
        r"SELECT {DEVICE_COLUMNS}
            FROM agent_room.push_device AS device
            JOIN agent_room.principal AS principal ON principal.id = device.principal_id
           WHERE device.installation_id = $1
              OR (device.app_id = $2 AND device.apns_environment = $3
                  AND device.apns_token = $4)
           ORDER BY device.id
           FOR UPDATE OF device"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(registration.installation_id.as_uuid())
        .bind(&registration.app_id)
        .bind(registration.environment.as_str())
        .bind(registration.token.as_str())
        .fetch_all(&mut **transaction)
        .await
        .map_err(|error| map_sqlx_error(operation, &error))?;
    rows.iter()
        .map(|row| decode_device(row, operation))
        .collect()
}

async fn delete_displaced(
    transaction: &mut Transaction<'_, Postgres>,
    displaced: &[PushDeviceRecord],
    operation: &'static str,
) -> RepositoryResult<()> {
    if displaced.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = displaced.iter().map(|device| device.id.as_uuid()).collect();
    sqlx::query("DELETE FROM agent_room.push_device WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&mut **transaction)
        .await
        .map_err(|error| map_sqlx_error(operation, &error))?;
    Ok(())
}

async fn update_kept(
    transaction: &mut Transaction<'_, Postgres>,
    id: PushDeviceId,
    registration: &PushDeviceRegistration,
    operation: &'static str,
) -> RepositoryResult<()> {
    let updated = sqlx::query(
        r"UPDATE agent_room.push_device
             SET app_id = $2, apns_token = $3, preview_key = $4, locale = $5, device_name = $6,
                 updated_at = greatest(updated_at, to_timestamp($7::double precision / 1000.0))
           WHERE id = $1",
    )
    .bind(id.as_uuid())
    .bind(&registration.app_id)
    .bind(registration.token.as_str())
    .bind(registration.preview_key.as_bytes().as_slice())
    .bind(registration.locale.as_str())
    .bind(
        registration
            .device_name
            .as_ref()
            .map(PushDeviceName::as_str),
    )
    .bind(registration.now.value())
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    if updated.rows_affected() == 1 {
        Ok(())
    } else {
        Err(RepositoryError::new(
            operation,
            RepositoryErrorKind::Conflict,
        ))
    }
}

async fn insert_device(
    transaction: &mut Transaction<'_, Postgres>,
    registration: &PushDeviceRegistration,
    operation: &'static str,
) -> RepositoryResult<()> {
    sqlx::query(
        r"INSERT INTO agent_room.push_device (
              id, principal_id, installation_id, platform, app_id, apns_environment,
              apns_token, preview_key, pushkey, locale, device_name, created_at, updated_at
          ) VALUES (
              $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
              to_timestamp($12::double precision / 1000.0),
              to_timestamp($12::double precision / 1000.0)
          )",
    )
    .bind(registration.id.as_uuid())
    .bind(registration.principal_id.as_uuid())
    .bind(registration.installation_id.as_uuid())
    .bind(PLATFORM)
    .bind(&registration.app_id)
    .bind(registration.environment.as_str())
    .bind(registration.token.as_str())
    .bind(registration.preview_key.as_bytes().as_slice())
    .bind(&registration.pushkey)
    .bind(registration.locale.as_str())
    .bind(
        registration
            .device_name
            .as_ref()
            .map(PushDeviceName::as_str),
    )
    .bind(registration.now.value())
    .execute(&mut **transaction)
    .await
    .map_err(|error| map_sqlx_error(operation, &error))?;
    Ok(())
}

/// 本人退出登录时删，回删掉的那一行。
async fn remove_device(
    pool: &PgPool,
    principal_id: PrincipalId,
    installation_id: PushInstallationId,
) -> RepositoryResult<Option<PushDeviceRecord>> {
    const OPERATION: &str = "push_device.remove";
    let query = format!(
        r"DELETE FROM agent_room.push_device AS device
           USING agent_room.principal AS principal
           WHERE device.principal_id = $1 AND device.installation_id = $2
             AND principal.id = device.principal_id
          RETURNING {DEVICE_COLUMNS}"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(principal_id.as_uuid())
        .bind(installation_id.as_uuid())
        .fetch_optional(pool)
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    row.map(|row| decode_device(&row, OPERATION)).transpose()
}

/// 这些人的设备，只算还在用的账户（删除中、已删、停用的不推）。按 Matrix ID、再按设备编号（建立的
/// 先后）排，同样的输入每次截到同样的那几台。
async fn devices_for_users(
    pool: &PgPool,
    matrix_user_ids: &[String],
    limit: usize,
) -> RepositoryResult<Vec<PushDeviceRecord>> {
    const OPERATION: &str = "push_device.for_users";
    if matrix_user_ids.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let query = format!(
        r"SELECT {DEVICE_COLUMNS}
            FROM agent_room.principal AS principal
            JOIN agent_room.push_device AS device ON device.principal_id = principal.id
           WHERE principal.matrix_user_id = ANY($1) AND principal.status = 'active'
           ORDER BY principal.matrix_user_id, device.id
           LIMIT $2"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(matrix_user_ids)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    rows.iter()
        .map(|row| decode_device(row, OPERATION))
        .collect()
}

/// Synapse 交来的 `pushkey`。账户不在用了也回 `None`：用例回 `rejected`，Synapse 自己删掉那个 pusher。
async fn device_by_pushkey(
    pool: &PgPool,
    pushkey: &str,
) -> RepositoryResult<Option<PushDeviceRecord>> {
    const OPERATION: &str = "push_device.by_pushkey";
    let query = format!(
        r"SELECT {DEVICE_COLUMNS}
            FROM agent_room.push_device AS device
            JOIN agent_room.principal AS principal ON principal.id = device.principal_id
           WHERE device.pushkey = $1 AND principal.status = 'active'"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(pushkey)
        .fetch_optional(pool)
        .await
        .map_err(|error| map_sqlx_error(OPERATION, &error))?;
    row.map(|row| decode_device(&row, OPERATION)).transpose()
}

fn decode_device(row: &PgRow, operation: &'static str) -> RepositoryResult<PushDeviceRecord> {
    let id: Uuid = decode_column(row, "id", operation)?;
    let principal_id: Uuid = decode_column(row, "principal_id", operation)?;
    let installation_id: Uuid = decode_column(row, "installation_id", operation)?;
    let environment: String = decode_column(row, "apns_environment", operation)?;
    let token: String = decode_column(row, "apns_token", operation)?;
    let preview_key: Vec<u8> = decode_column(row, "preview_key", operation)?;
    let locale: String = decode_column(row, "locale", operation)?;
    let device_name: Option<String> = decode_column(row, "device_name", operation)?;
    let corrupt = |_| corrupt_data(operation);
    Ok(PushDeviceRecord {
        id: PushDeviceId::from_uuid(id),
        principal_id: PrincipalId::from_uuid(principal_id),
        matrix_user_id: decode_column(row, "matrix_user_id", operation)?,
        installation_id: PushInstallationId::from_uuid(installation_id),
        app_id: decode_column(row, "app_id", operation)?,
        environment: ApnsEnvironment::parse(&environment).map_err(corrupt)?,
        token: ApnsToken::parse(&token).map_err(corrupt)?,
        preview_key: PushPreviewKey::from_bytes(&preview_key).map_err(corrupt)?,
        pushkey: decode_column(row, "pushkey", operation)?,
        locale: PushLocale::parse(&locale).map_err(corrupt)?,
        device_name: device_name
            .as_deref()
            .map(PushDeviceName::parse)
            .transpose()
            .map_err(corrupt)?,
    })
}
