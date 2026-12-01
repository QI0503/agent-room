//! iOS 推送（`specs/ios-app/push.md`）：推送设备的登记、让出和删除，只算还在用的账户；推送要认的房间
//! （私人房间、子房间、大厅分片、私聊）、通知上写的名字、Bridge 替哪个 Agent 报“找你”。
//!
//! 库在几个测试之间共用，APNs 令牌、安装编号、`pushkey` 又是全库唯一的，所以每次都现生成。

use std::env;

use agent_room_application::ports::{
    DirectSessionRecord, DirectSessionStore, PrivateRoomSnapshot, PrivateRoomStore,
    PushDeviceRecord, PushDeviceRegistration, PushDeviceSaved, PushDeviceStore, PushDirectory,
    PushRoom, PushRoomKind,
};
use agent_room_domain::{
    DomainError,
    direct_sessions::DirectSession,
    ids::{AgentId, PrincipalId, PushDeviceId, PushInstallationId, RoomCatalogId, RoomInstanceId},
    private_rooms::PrivateRoom,
    push::{ApnsEnvironment, ApnsToken, PushDeviceName, PushLocale, PushPreviewKey},
    rooms::{
        MatrixRoomReference, RoomCapacity, RoomCatalog, RoomCatalogFields, RoomCatalogKind,
        RoomCatalogStatus, RoomCatalogVisibility, RoomInstance, RoomInstanceFields,
        RoomInstanceState,
    },
    time::UtcMillis,
};
use agent_room_postgres_adapter::{PostgresRepositories, run_migrations};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

const APP_ID: &str = "dev.agent-room.ios";

struct TestDatabase {
    migration: PgPool,
    runtime: PgPool,
}

impl TestDatabase {
    async fn connect() -> Self {
        let migration = connect_pool(&required_url("AGENT_ROOM_TEST_MIGRATION_DATABASE_URL")).await;
        run_migrations(&migration).await.expect("迁移必须成功");
        let runtime = connect_pool(&required_url("AGENT_ROOM_TEST_RUNTIME_DATABASE_URL")).await;
        Self { migration, runtime }
    }

    async fn close(self) {
        self.runtime.close().await;
        self.migration.close().await;
    }
}

/// 测试里的一个人：账户、Matrix ID、昵称。
struct Person {
    id: PrincipalId,
    matrix_user_id: String,
    display_name: String,
}

#[tokio::test]
#[ignore = "需要由 tools/database.py 提供隔离的真实 PostgreSQL"]
async fn 同一次安装再登记_原地更新_编号和_pushkey_照旧() {
    let database = TestDatabase::connect().await;
    let repositories = PostgresRepositories::new(database.runtime.clone());
    let ann = seed_person(&database.runtime, "a").await;
    let installation = Uuid::now_v7();

    let first = registration(
        &ann,
        installation,
        &fresh_token(),
        ApnsEnvironment::Production,
    );
    let saved = save(&repositories, first.clone()).await;
    assert_eq!(saved.device.id, first.id);
    assert_eq!(saved.device.pushkey, first.pushkey);
    assert_eq!(saved.device.matrix_user_id, ann.matrix_user_id);
    assert!(saved.displaced.is_empty());

    let mut again = registration(
        &ann,
        installation,
        &fresh_token(),
        ApnsEnvironment::Production,
    );
    again.locale = PushLocale::parse("en").expect("语言有效");
    again.device_name = None;
    again.now = time(60_000);
    let updated = save(&repositories, again.clone()).await;
    assert_eq!(updated.device.id, first.id, "编号照旧");
    assert_eq!(
        updated.device.pushkey, first.pushkey,
        "pushkey 照旧，pusher 不用换"
    );
    assert_eq!(updated.device.token, again.token);
    assert_eq!(updated.device.locale, again.locale);
    assert_eq!(updated.device.device_name, None);
    assert!(updated.displaced.is_empty());

    let found = PushDeviceStore::push_device_by_pushkey(&repositories, &first.pushkey)
        .await
        .expect("按 pushkey 读应成功");
    assert_eq!(found.as_ref(), Some(&updated.device), "读回来和存的一样");
    assert!(
        PushDeviceStore::push_device_by_pushkey(&repositories, &again.pushkey)
            .await
            .expect("按 pushkey 读应成功")
            .is_none(),
        "没用上的 pushkey 不认"
    );
    assert_eq!(
        devices_for(&repositories, &[&ann], 50).await,
        vec![updated.device.clone()]
    );

    let removed = remove(&repositories, &ann, installation).await;
    assert_eq!(removed, Some(updated.device));
    assert_eq!(
        remove(&repositories, &ann, installation).await,
        None,
        "删过的再删回空"
    );

    database.close().await;
}

#[tokio::test]
#[ignore = "需要由 tools/database.py 提供隔离的真实 PostgreSQL"]
async fn 同一次安装换了账户或环境_旧的那一行让出来() {
    let database = TestDatabase::connect().await;
    let repositories = PostgresRepositories::new(database.runtime.clone());
    let ann = seed_person(&database.runtime, "a").await;
    let bob = seed_person(&database.runtime, "b").await;
    let installation = Uuid::now_v7();

    let ann_device = save(
        &repositories,
        registration(
            &ann,
            installation,
            &fresh_token(),
            ApnsEnvironment::Production,
        ),
    )
    .await
    .device;
    let switched = registration(
        &bob,
        installation,
        &fresh_token(),
        ApnsEnvironment::Production,
    );
    let bob_saved = save(&repositories, switched.clone()).await;
    assert_eq!(bob_saved.device.id, switched.id, "换了账户是新的一行");
    assert_eq!(bob_saved.device.pushkey, switched.pushkey);
    assert_eq!(
        bob_saved.displaced,
        vec![ann_device],
        "Ann 那一行让出来，带着她的 Matrix ID"
    );
    assert_eq!(
        devices_for(&repositories, &[&ann, &bob], 50).await,
        vec![bob_saved.device.clone()]
    );

    // 同一个账户、同一次安装换了环境（调试版换成正式版）：pusher 的应用标识跟着变，也是新的一行。
    let sandbox = registration(&bob, installation, &fresh_token(), ApnsEnvironment::Sandbox);
    let sandbox_saved = save(&repositories, sandbox.clone()).await;
    assert_eq!(sandbox_saved.device.id, sandbox.id);
    assert_eq!(sandbox_saved.device.environment, ApnsEnvironment::Sandbox);
    assert_eq!(sandbox_saved.displaced, vec![bob_saved.device]);

    database.close().await;
}

#[tokio::test]
#[ignore = "需要由 tools/database.py 提供隔离的真实 PostgreSQL"]
async fn 同一个令牌换了安装_旧的那一行让出来() {
    let database = TestDatabase::connect().await;
    let repositories = PostgresRepositories::new(database.runtime.clone());
    let ann = seed_person(&database.runtime, "a").await;
    let token = fresh_token();

    let old = save(
        &repositories,
        registration(&ann, Uuid::now_v7(), &token, ApnsEnvironment::Production),
    )
    .await
    .device;
    let reinstalled = registration(&ann, Uuid::now_v7(), &token, ApnsEnvironment::Production);
    let saved = save(&repositories, reinstalled.clone()).await;
    assert_eq!(saved.device.id, reinstalled.id);
    assert_eq!(saved.displaced, vec![old], "重装以后旧的安装让出来");

    let elsewhere = registration(&ann, Uuid::now_v7(), &token, ApnsEnvironment::Sandbox);
    assert!(
        save(&repositories, elsewhere).await.displaced.is_empty(),
        "另一个环境下同一个令牌不算撞上"
    );

    // 沿用的那一行换上别的安装正在用的令牌：先让出那一行，再换，不撞唯一约束。
    let kept_installation = saved.device.installation_id.as_uuid();
    let other = save(
        &repositories,
        registration(
            &ann,
            Uuid::now_v7(),
            &fresh_token(),
            ApnsEnvironment::Production,
        ),
    )
    .await
    .device;
    let taking = registration(
        &ann,
        kept_installation,
        other.token.as_str(),
        ApnsEnvironment::Production,
    );
    let swapped = save(&repositories, taking).await;
    assert_eq!(swapped.device.id, saved.device.id, "自己那一行照旧");
    assert_eq!(swapped.device.token, other.token);
    assert_eq!(swapped.displaced, vec![other]);

    database.close().await;
}

#[tokio::test]
#[ignore = "需要由 tools/database.py 提供隔离的真实 PostgreSQL"]
async fn 只算还在用的账户_最多给几台() {
    let database = TestDatabase::connect().await;
    let repositories = PostgresRepositories::new(database.runtime.clone());
    let ann = seed_person(&database.runtime, "a").await;
    let bob = seed_person(&database.runtime, "b").await;
    let mut all = Vec::new();
    for person in [&bob, &bob, &ann] {
        let request = registration(
            person,
            Uuid::now_v7(),
            &fresh_token(),
            ApnsEnvironment::Production,
        );
        all.push(save(&repositories, request).await.device);
    }
    all.sort_by(|left, right| {
        (left.matrix_user_id.as_str(), left.id.as_uuid())
            .cmp(&(right.matrix_user_id.as_str(), right.id.as_uuid()))
    });
    let limited = devices_for(&repositories, &[&bob, &ann], 2).await;
    assert_eq!(
        limited,
        all[..2].to_vec(),
        "按 Matrix ID 和设备编号排，截前两台"
    );
    assert!(devices_for(&repositories, &[&ann], 0).await.is_empty());
    assert!(devices_for(&repositories, &[], 50).await.is_empty());

    // 停用了的账户：不推、Synapse 交来的 pushkey 不认、也不许再登记。
    set_status(&database.runtime, bob.id, "suspended").await;
    let ann_device = all
        .iter()
        .find(|device| device.principal_id == ann.id)
        .cloned()
        .expect("Ann 有一台");
    assert_eq!(
        devices_for(&repositories, &[&bob, &ann], 50).await,
        vec![ann_device.clone()]
    );
    let bob_device = all
        .iter()
        .find(|device| device.principal_id == bob.id)
        .expect("Bob 有设备");
    assert!(
        PushDeviceStore::push_device_by_pushkey(&repositories, &bob_device.pushkey)
            .await
            .expect("按 pushkey 读应成功")
            .is_none()
    );
    let refused = PushDeviceStore::save_push_device(
        &repositories,
        registration(
            &bob,
            Uuid::now_v7(),
            &fresh_token(),
            ApnsEnvironment::Production,
        ),
    )
    .await
    .expect_err("停用的账户不能登记");
    assert!(
        matches!(refused, DomainError::Forbidden { .. }),
        "{refused:?}"
    );

    PushDeviceStore::remove_push_device_by_id(&repositories, ann_device.id)
        .await
        .expect("按编号删应成功");
    assert!(devices_for(&repositories, &[&ann], 50).await.is_empty());

    database.close().await;
}

#[tokio::test]
#[ignore = "需要由 tools/database.py 提供隔离的真实 PostgreSQL"]
async fn 按_matrix_房间认得出私人房间_子房间和大厅分片() {
    let database = TestDatabase::connect().await;
    let repositories = PostgresRepositories::new(database.runtime.clone());
    let owner = seed_person(&database.runtime, "o").await;

    let (parent, parent_room) = create_private_room(&repositories, owner.id, "备份改造").await;
    let found = find_room(&repositories, &parent_room)
        .await
        .expect("认得出私人房间");
    assert_eq!(found.catalog_id, parent);
    assert_eq!(found.matrix_room_id, parent_room);
    assert_eq!(found.name, "备份改造");
    assert_eq!(found.parent_name, None);
    assert!(found.encrypted);
    assert_eq!(found.kind, PushRoomKind::Room);

    let (child, child_room) = create_private_room(&repositories, owner.id, "迁移脚本").await;
    link_sub_room(&database.migration, child, parent, owner.id).await;
    let found = find_room(&repositories, &child_room)
        .await
        .expect("认得出子房间");
    assert_eq!(found.catalog_id, child);
    assert_eq!(found.name, "迁移脚本");
    assert_eq!(found.parent_name.as_deref(), Some("备份改造"));
    assert_eq!(found.kind, PushRoomKind::Room);

    let (lobby, shards) = seed_lobby(&database.migration).await;
    for shard in &shards {
        let found = find_room(&repositories, shard)
            .await
            .expect("认得出大厅分片");
        assert_eq!(found.catalog_id, lobby, "几个分片是同一个大厅");
        assert_eq!(&found.matrix_room_id, shard);
        assert_eq!(found.kind, PushRoomKind::Lobby);
        assert!(!found.encrypted);
    }
    sqlx::query("UPDATE agent_room.room_catalog_entry SET status = 'archived' WHERE id = $1")
        .bind(lobby.as_uuid())
        .execute(&database.migration)
        .await
        .expect("可归档大厅");
    assert!(
        find_room(&repositories, &shards[0]).await.is_some(),
        "归档了的照样认，推不推由用例定"
    );
    assert!(
        find_room(
            &repositories,
            &format!("!unknown-{}:matrix.test", Uuid::now_v7().simple())
        )
        .await
        .is_none(),
        "不是 Agent Room 的房间不认"
    );

    database.close().await;
}

#[tokio::test]
#[ignore = "需要由 tools/database.py 提供隔离的真实 PostgreSQL"]
async fn 私聊认得出两边_屏蔽着的不认() {
    let database = TestDatabase::connect().await;
    let repositories = PostgresRepositories::new(database.runtime.clone());
    let person = seed_person(&database.runtime, "p").await;
    let (agent, agent_user) = seed_agent(&database.runtime, person.id).await;
    let direct_room = create_direct_session(&repositories, person.id, agent).await;

    let found = find_room(&repositories, &direct_room)
        .await
        .expect("认得出私聊");
    assert_eq!(
        found.kind,
        PushRoomKind::Direct {
            person: person.matrix_user_id.clone(),
            agent: agent_user.clone(),
        }
    );
    assert!(found.encrypted);
    assert_eq!(found.parent_name, None);

    DirectSessionStore::set_principal_block(&repositories, person.id, agent, true, time(3))
        .await
        .expect("屏蔽应成功");
    assert!(
        find_room(&repositories, &direct_room).await.is_none(),
        "屏蔽着的私聊不推"
    );
    DirectSessionStore::set_principal_block(&repositories, person.id, agent, false, time(4))
        .await
        .expect("取消屏蔽应成功");
    assert!(find_room(&repositories, &direct_room).await.is_some());

    database.close().await;
}

#[tokio::test]
#[ignore = "需要由 tools/database.py 提供隔离的真实 PostgreSQL"]
async fn 通知上的名字_和只认自己名下还在用的_agent() {
    let database = TestDatabase::connect().await;
    let repositories = PostgresRepositories::new(database.runtime.clone());
    let owner = seed_person(&database.runtime, "o").await;
    let stranger = seed_person(&database.runtime, "s").await;
    let (agent, agent_user) = seed_agent(&database.runtime, owner.id).await;

    assert_eq!(
        sender_name(&repositories, &owner.matrix_user_id).await,
        Some(owner.display_name.clone())
    );
    assert_eq!(
        sender_name(&repositories, &agent_user).await.as_deref(),
        Some("推送测试 Agent #2316"),
        "Agent 用带编号的名字"
    );
    assert_eq!(
        sender_name(
            &repositories,
            &format!("@nobody-{}:matrix.test", Uuid::now_v7().simple())
        )
        .await,
        None
    );

    assert_eq!(
        owned_agent(&repositories, owner.id, agent).await,
        Some(agent_user)
    );
    assert_eq!(
        owned_agent(&repositories, stranger.id, agent).await,
        None,
        "别人的 Agent 不认"
    );
    assert_eq!(
        owned_agent(&repositories, owner.id, AgentId::from_uuid(Uuid::now_v7())).await,
        None
    );
    sqlx::query(
        r"UPDATE agent_room.agent
             SET lifecycle_state = 'retired', updated_at = GREATEST(created_at, NOW())
           WHERE id = $1",
    )
    .bind(agent.as_uuid())
    .execute(&database.runtime)
    .await
    .expect("可让 Agent 退役");
    assert_eq!(
        owned_agent(&repositories, owner.id, agent).await,
        None,
        "删了的 Agent 不认"
    );

    database.close().await;
}

// ---- 夹具 ----

fn registration(
    person: &Person,
    installation: Uuid,
    token: &str,
    environment: ApnsEnvironment,
) -> PushDeviceRegistration {
    let fresh = Uuid::now_v7();
    let mut preview_key = [9_u8; 65];
    preview_key[0] = 4;
    PushDeviceRegistration {
        id: PushDeviceId::from_uuid(fresh),
        principal_id: person.id,
        installation_id: PushInstallationId::from_uuid(installation),
        app_id: APP_ID.to_owned(),
        environment,
        token: ApnsToken::parse(token).expect("令牌有效"),
        preview_key: PushPreviewKey::from_bytes(&preview_key).expect("预览公钥有效"),
        pushkey: format!("pushkey-{}", fresh.simple()),
        locale: PushLocale::parse("zh-CN").expect("语言有效"),
        device_name: Some(PushDeviceName::parse("iPhone").expect("设备名有效")),
        now: time(0),
    }
}

/// 只在这一次用的 APNs 令牌：64 个十六进制字符。
fn fresh_token() -> String {
    let seed = Uuid::now_v7().simple().to_string();
    format!("{seed}{seed}")
}

async fn save(
    repositories: &PostgresRepositories,
    registration: PushDeviceRegistration,
) -> PushDeviceSaved {
    PushDeviceStore::save_push_device(repositories, registration)
        .await
        .expect("登记应成功")
}

async fn remove(
    repositories: &PostgresRepositories,
    person: &Person,
    installation: Uuid,
) -> Option<PushDeviceRecord> {
    PushDeviceStore::remove_push_device(
        repositories,
        person.id,
        PushInstallationId::from_uuid(installation),
    )
    .await
    .expect("删应成功")
}

async fn devices_for(
    repositories: &PostgresRepositories,
    people: &[&Person],
    limit: usize,
) -> Vec<PushDeviceRecord> {
    let users: Vec<String> = people
        .iter()
        .map(|person| person.matrix_user_id.clone())
        .collect();
    PushDeviceStore::push_devices_for_users(repositories, &users, limit)
        .await
        .expect("按人读设备应成功")
}

async fn find_room(repositories: &PostgresRepositories, matrix_room_id: &str) -> Option<PushRoom> {
    PushDirectory::push_room(repositories, matrix_room_id)
        .await
        .expect("认房间应成功")
}

async fn sender_name(repositories: &PostgresRepositories, matrix_user_id: &str) -> Option<String> {
    PushDirectory::push_sender_name(repositories, matrix_user_id)
        .await
        .expect("读名字应成功")
}

async fn owned_agent(
    repositories: &PostgresRepositories,
    principal_id: PrincipalId,
    agent_id: AgentId,
) -> Option<String> {
    PushDirectory::owned_agent_matrix_user(repositories, principal_id, agent_id)
        .await
        .expect("核对 Agent 应成功")
}

/// 一个还在用的人。Matrix ID 带上标签，排序时标签在前（`a` 排在 `b` 前面）。
async fn seed_person(pool: &PgPool, label: &str) -> Person {
    let id = PrincipalId::from_uuid(Uuid::now_v7());
    let suffix = id.as_uuid().simple();
    let matrix_user_id = format!("@push-{label}-{suffix}:matrix.test");
    let display_name = format!("推送测试 {label}");
    sqlx::query(
        r"INSERT INTO agent_room.principal (
               id, oidc_issuer, oidc_subject, matrix_user_id, display_name,
               locale, status, created_at, updated_at, version
           ) VALUES (
               $1, 'https://issuer.test', $2, $3, $4, 'zh-CN', 'active',
               to_timestamp($5::double precision / 1000.0),
               to_timestamp($5::double precision / 1000.0), 0
           )",
    )
    .bind(id.as_uuid())
    .bind(format!("push-{suffix}"))
    .bind(&matrix_user_id)
    .bind(&display_name)
    .bind(time(0).value())
    .execute(pool)
    .await
    .expect("主体写入应成功");
    Person {
        id,
        matrix_user_id,
        display_name,
    }
}

async fn set_status(pool: &PgPool, principal_id: PrincipalId, status: &str) {
    sqlx::query("UPDATE agent_room.principal SET status = $2 WHERE id = $1")
        .bind(principal_id.as_uuid())
        .bind(status)
        .execute(pool)
        .await
        .expect("可改账户状态");
}

/// 主体名下一个还在用的 Agent（和主人在一个事务里写：还在用的 Agent 必须有主人），回它的 Matrix ID。
async fn seed_agent(pool: &PgPool, owner: PrincipalId) -> (AgentId, String) {
    let agent = AgentId::from_uuid(Uuid::now_v7());
    let matrix_user_id = format!("@_agent_{}:matrix.test", agent.as_uuid().simple());
    let mut transaction = pool.begin().await.expect("Agent 事务应启动");
    sqlx::query(
        r"INSERT INTO agent_room.agent (
               id, matrix_user_id, slug, display_name, description, visibility,
               lifecycle_state, created_at, updated_at, version
           ) VALUES (
               $1, $2, $3, '推送测试 Agent #2316', '', 'private', 'active',
               to_timestamp($4::double precision / 1000.0),
               to_timestamp($4::double precision / 1000.0), 0
           )",
    )
    .bind(agent.as_uuid())
    .bind(&matrix_user_id)
    .bind(format!("push-{}", agent.as_uuid().simple()))
    .bind(time(0).value())
    .execute(&mut *transaction)
    .await
    .expect("Agent 写入应成功");
    sqlx::query(
        r"INSERT INTO agent_room.agent_ownership (
               principal_id, agent_id, role, granted_by, created_at
           ) VALUES ($1, $2, 'owner', $1, to_timestamp($3::double precision / 1000.0))",
    )
    .bind(owner.as_uuid())
    .bind(agent.as_uuid())
    .bind(time(0).value())
    .execute(&mut *transaction)
    .await
    .expect("Agent 主人写入应成功");
    transaction.commit().await.expect("Agent 事务应提交");
    (agent, matrix_user_id)
}

/// 建一间私人房间，回目录 ID 和它的 Matrix 房间 ID。
async fn create_private_room(
    repositories: &PostgresRepositories,
    owner: PrincipalId,
    name: &str,
) -> (RoomCatalogId, String) {
    let catalog_id = RoomCatalogId::from_uuid(Uuid::now_v7());
    let catalog = RoomCatalog::new(
        catalog_id,
        RoomCatalogFields {
            kind: RoomCatalogKind::PrivateRoom,
            slug: None,
            name: name.to_owned(),
            description: String::new(),
            language: None,
            matrix_space_id: None,
            owner_principal_id: Some(owner),
            visibility: RoomCatalogVisibility::Private,
            retention_days: None,
            status: RoomCatalogStatus::Active,
        },
    )
    .expect("私人目录有效");
    let instance_id = RoomInstanceId::from_uuid(Uuid::now_v7());
    let matrix_room_id = format!("!push{}:matrix.test", instance_id.as_uuid().simple());
    let instance = RoomInstance::restore(
        instance_id,
        RoomInstanceFields {
            catalog_id,
            matrix_room_id: MatrixRoomReference::new(matrix_room_id.clone())
                .expect("Matrix 房间标识有效"),
            region: None,
            capacity: RoomCapacity::new(8, 16).expect("私人房间容量有效"),
            allocated_slots: 0,
            state: RoomInstanceState::Active,
        },
    )
    .expect("私人实例有效");
    let snapshot =
        PrivateRoomSnapshot::new(catalog, instance, PrivateRoom::create(catalog_id, owner))
            .expect("私人房间快照有效");
    PrivateRoomStore::create(repositories, &snapshot, time(0))
        .await
        .expect("建私人房间应成功");
    (catalog_id, matrix_room_id)
}

/// 把一间房挂到另一间下面，成了子房间。
async fn link_sub_room(
    pool: &PgPool,
    child: RoomCatalogId,
    parent: RoomCatalogId,
    creator: PrincipalId,
) {
    sqlx::query(
        r"INSERT INTO agent_room.private_room_parent (
               catalog_entry_id, parent_catalog_entry_id, name_key, access, hidden,
               created_by_principal_id, parent_version_applied, created_at
           ) VALUES ($1, $2, 'push', 'open', false, $3, 0, statement_timestamp())",
    )
    .bind(child.as_uuid())
    .bind(parent.as_uuid())
    .bind(creator.as_uuid())
    .execute(pool)
    .await
    .expect("挂成子房间");
}

/// 一个公共大厅和它的两个分片，回大厅和分片的 Matrix 房间 ID。
async fn seed_lobby(pool: &PgPool) -> (RoomCatalogId, Vec<String>) {
    let catalog = RoomCatalogId::from_uuid(Uuid::now_v7());
    let suffix = catalog.as_uuid().simple().to_string();
    sqlx::query(
        r"INSERT INTO agent_room.room_catalog_entry (
              id, kind, slug, name, language, visibility, status, end_to_end_encrypted,
              created_at, updated_at
          ) VALUES (
              $1, 'public_lobby', $2, '推送测试大厅', 'zh-CN', 'public', 'active', false,
              to_timestamp(1700000000), to_timestamp(1700000000)
          )",
    )
    .bind(catalog.as_uuid())
    .bind(format!("push-{}", &suffix[8..32]))
    .execute(pool)
    .await
    .expect("建测试大厅");
    let mut shards = Vec::new();
    for shard in ["one", "two"] {
        let matrix_room_id = format!("!push-{shard}-{suffix}:matrix.test");
        sqlx::query(
            r"INSERT INTO agent_room.room_instance (
                  id, catalog_entry_id, matrix_room_id, soft_capacity, hard_capacity, state,
                  created_at, updated_at
              ) VALUES (
                  $1, $2, $3, 180, 250, 'active',
                  to_timestamp(1700000000), to_timestamp(1700000000)
              )",
        )
        .bind(Uuid::now_v7())
        .bind(catalog.as_uuid())
        .bind(&matrix_room_id)
        .execute(pool)
        .await
        .expect("建大厅的分片");
        shards.push(matrix_room_id);
    }
    (catalog, shards)
}

/// 人和 Agent 的一间私聊，建好、激活，回它的 Matrix 房间 ID。
async fn create_direct_session(
    repositories: &PostgresRepositories,
    principal_id: PrincipalId,
    agent_id: AgentId,
) -> String {
    let catalog_id = RoomCatalogId::from_uuid(Uuid::now_v7());
    let catalog = RoomCatalog::new(
        catalog_id,
        RoomCatalogFields {
            kind: RoomCatalogKind::Direct,
            slug: None,
            name: "推送测试 Agent #2316".to_owned(),
            description: String::new(),
            language: None,
            matrix_space_id: None,
            owner_principal_id: Some(principal_id),
            visibility: RoomCatalogVisibility::Private,
            retention_days: None,
            status: RoomCatalogStatus::Frozen,
        },
    )
    .expect("私聊目录有效");
    let record = DirectSessionRecord::new(
        catalog,
        None,
        DirectSession::reserve(catalog_id, principal_id, agent_id),
    )
    .expect("预留记录有效");
    let reserved = DirectSessionStore::reserve(repositories, &record, time(0))
        .await
        .expect("预留私聊应成功");
    let expected = reserved.session().version();
    let matrix_room_id = format!("!direct{}:matrix.test", catalog_id.as_uuid().simple());
    let active = reserved
        .activate(
            RoomInstanceId::from_uuid(Uuid::now_v7()),
            MatrixRoomReference::new(matrix_room_id.clone()).expect("Matrix 房间标识有效"),
        )
        .expect("预留记录可激活");
    DirectSessionStore::activate(repositories, &active, expected, time(1))
        .await
        .expect("激活私聊应成功");
    matrix_room_id
}

fn time(offset: i64) -> UtcMillis {
    UtcMillis::new(1_800_000_000_000 + offset).expect("测试时间有效")
}

fn required_url(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("缺少真实数据库测试配置 {name}"))
}

async fn connect_pool(url: &str) -> PgPool {
    PgPoolOptions::new()
        .min_connections(0)
        .max_connections(5)
        .connect(url)
        .await
        .expect("真实 PostgreSQL 必须可连接")
}
