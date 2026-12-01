-- iOS 推送（specs/ios-app/push.md）：登记了推送的手机。一次安装、一个账户一行。
--
-- pushkey 是控制面生成的随机值，以应用服务替本人登记成 Synapse 的 pusher；Synapse 把要通知的事件
-- 连同它交给控制面的推送网关，控制面照它找到这一行。不是 APNs 令牌，泄露了也推不到这台手机以外。
--
-- 退出登录、换账号、APNs 说令牌没了、删账户时删。只加表，上一版控制面不读也不写它：迁移可以在切换
-- 服务器之前运行，回滚照常（回滚以后 Synapse 里登记的 pusher 推不到人，回 404，Synapse 自己退避）。
CREATE TABLE agent_room.push_device (
    id uuid PRIMARY KEY,
    principal_id uuid NOT NULL REFERENCES agent_room.principal (id) ON DELETE CASCADE,
    -- 外壳第一次启动时生成的 UUID。同一次安装换了账号，旧账户那一行删掉。
    installation_id uuid NOT NULL,
    platform text NOT NULL,
    app_id text NOT NULL,
    apns_environment text NOT NULL,
    apns_token text NOT NULL,
    -- 预览公钥：65 字节的 P-256 未压缩点。只有这台手机的私钥解得开封存给它的“谁、在哪”和正文。
    preview_key bytea NOT NULL,
    pushkey text NOT NULL,
    locale text NOT NULL,
    device_name text,
    created_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL,
    CONSTRAINT push_device_id_v7 CHECK (substring(id::text, 15, 1) = '7'),
    CONSTRAINT push_device_platform CHECK (platform IN ('ios')),
    CONSTRAINT push_device_app_id_length CHECK (length(app_id) BETWEEN 1 AND 128),
    CONSTRAINT push_device_environment CHECK (apns_environment IN ('sandbox', 'production')),
    CONSTRAINT push_device_token_format CHECK (apns_token ~ '^[0-9a-f]{64,200}$'),
    CONSTRAINT push_device_preview_key_length CHECK (
        octet_length(preview_key) = 65 AND get_byte(preview_key, 0) = 4
    ),
    CONSTRAINT push_device_pushkey_length CHECK (length(pushkey) BETWEEN 32 AND 128),
    CONSTRAINT push_device_locale_length CHECK (length(locale) BETWEEN 1 AND 35),
    CONSTRAINT push_device_name_length CHECK (
        device_name IS NULL OR length(device_name) BETWEEN 1 AND 64
    ),
    CONSTRAINT push_device_timestamp_order CHECK (updated_at >= created_at),
    CONSTRAINT push_device_installation_unique UNIQUE (installation_id),
    CONSTRAINT push_device_pushkey_unique UNIQUE (pushkey),
    -- 同一个 APNs 令牌只属于一次登记：换了账号、重装以后旧的那一行让出来。
    CONSTRAINT push_device_token_unique UNIQUE (app_id, apns_environment, apns_token)
);

-- 按收件人找设备、下载我的数据。
CREATE INDEX push_device_principal_idx ON agent_room.push_device (principal_id);

GRANT SELECT, INSERT, UPDATE, DELETE ON agent_room.push_device TO agent_room_runtime;
