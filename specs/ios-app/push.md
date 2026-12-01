# iOS 推送

[iOS 客户端](./design.md)的“以后”第 1 条。关了应用以后把人叫回来，是做手机应用的原因（CLAUDE.md“产品决定”：不发邮件提醒，等手机应用的推送）。

## 状态

- 2026-11-30 维护者定了两件事（下面“维护者定的”），同一天写设计、开始做。
- 2026-11-30 P2 封存（`message-crypto-adapter` 的 `push_preview`）：测试向量放在 `packages/protocol/fixtures/push-preview-v1.json`，网页（P5）、iOS（P7）用同一份，三边逐字节对上。
- 2026-11-30 P3、P4 控制面：
  - 控制面：表 `push_device`（迁移 `202611300001`，没有“连续失败次数”这一列，APNs 说令牌没了就删）；用例 `application` 的 `push`（提示、批次、节流都在内存里）；库 `postgres-adapter` 的 `push`（只认 `status = 'active'` 的账户；私聊里有一方屏蔽了另一方时认不出这间房，不推）；Synapse `matrix-provisioning-adapter` 的 `push`（冒充本人时先看他在不在房间里，不在当没有人，免得应用服务替不在房间的人读到名单）；APNs `apps/control-plane/src/apns.rs`（令牌 50 分钟换一次，403 作废重签；410 和 `BadDeviceToken`、`DeviceTokenNotForTopic`、`Unregistered` 删设备）；接口 `features/push.rs`；后台 `push_delivery.rs` 每半秒一轮，只在开了推送时跑。删账户删 `push_device`，下载的数据多 `pushDevices`（不带令牌、预览公钥、`pushkey`）。
  - 和设计不一样的：没有要封存正文的手机时 `hintId` 回 `null`（网页的校验跟着改了）；同一条报第二次不推第二遍。网络 Agent 回复的那句是谁说的从它的消息记录里找，找不到不算回复谁。
  - 部署（`tools/prodops`、`infra/production`）：部署配置的 `push.apns` 不写就是没开，Synapse 的配置和容器原样不动。开了才往生成的 `compose.workers.json` 里给控制面和 Synapse 接上 `push` 网络、给 homeserver 写 `ip_range_whitelist`：固定地址在多个控制面副本时用不了，没开时也没有钥匙文件可挂；开了推送时部署配置不许多个控制面副本。`push` 网络另设 `ip_range: 10.231.218.4/30`，Docker 不会把 `.2` 自动分给先起来的 Synapse。推送由 Synapse 主进程发（没设 `pusher_instances`），worker 不接这个网络。Caddy 在 API 域名上 `respond /_matrix/push/* 404`，应用域名上 `/_agent-room/api/_matrix/push/*` 回 404。`render.py` 改了，发版实机验收要设备码；部署配置里的 `push` 要等这一版部署以后再写（旧的渲染不认这一段）。
  - 看过的：单元和流程测试（`application` 的 `push_flow` 10 个、控制面接口和 APNs 假服务器）、整个 workspace 的 clippy。没看过的：真数据库、真 Synapse 的测试（标了 `#[ignore]`，要派发 `suite=all`），真 APNs（要 P8 的钥匙和真机）。
- 2026-11-30 P5 网页（`apps/web/src/features/push`）：在 iOS 应用里（外壳的 `capabilities` 有 `push`）登录好、`GET /push/config` 说开着时经外壳 `push.register` 要令牌，再 `PUT /push/devices/{installationId}`；令牌变了（`window` 上的 `agentroom:push-changed`）、换了账户重新登记，同一个账户同一份令牌一次登录只 PUT 一次；退出登录、换账号以前尽力 `DELETE`，最多等 1.5 秒，不挡退出。浏览器、桌面端、iOS 里发完消息（拿到事件 ID）点了别人、回复了别人或者 @所有人就报 `POST /push/hints`（点自己、回复自己不算，不是回复就不带 `replyTo`），再给回来的每台手机封存 `{"v":1,"eventId":…,"text":…}`（去掉首尾空白，超过 280 个字符留前 279 个加“…”，一共 280 个），`POST /push/hints/{hintId}/texts`；同一条事件只报一次，不等、出错只写调试日志。外壳回的 `apnsEnvironment` 网页只认 `production`、`sandbox`，`installationId` 照外壳给的原样放进地址（Swift 的 UUID 是大写）。隐私说明页同一步改了。
- 2026-11-30 P6 Bridge：本机 Agent 发完一条聊天，在后台经设备签名的 `/devices/current/push/hints` 报，带 `agentId`；不加密的房间里没点名、没回复、没 @所有人 的不报（Synapse 自己交点了名的），加密的房间都报（私聊里每一句都推，Bridge 不知道这间是不是私聊）。回复的那句是谁说的从这台电脑的消息库里找。同一条只报一次。
  - 看过的：Bridge 的封存能被测试向量里那台手机解开、整个 workspace 的 clippy。没看过的：真机上收到。
- 2026-11-30 P7 iOS（`apps/ios`）：外壳启动时备好预览钥匙（P-256，存在钥匙串里外壳和通知扩展共用的 `<团队前缀>dev.agent-room.ios.shared`，第一次解锁以后能读、只在这台手机上、不进备份）和安装编号（App Group `group.dev.agent-room.ios` 里，小写的 UUID）。网页 `push.register` 时外壳先要通知权限，再向系统要 APNs 令牌，回上面“接口”里那几项：`apnsEnvironment` 调试版是 `sandbox`、发布版是 `production`（构建设置 `APS_ENVIRONMENT`），`locale` 按应用此刻用的语言报 `zh-CN` 或 `en`，`deviceName` 是 `iPhone`、`iPad`；15 秒拿不到令牌回 `unavailable` 加 `timeout`，系统报错回 `registration_failed`，钥匙串用不了回 `preview_key_unavailable`。登记成功过以后每次启动再要一次令牌，令牌、编号、公钥里有一样和上次交给网页的不一样，就在页面上发 `agentroom:push-changed`（正在登记的那一次自己带着新令牌回去，不另发）。通知扩展 `AgentRoomNotificationService`（`dev.agent-room.ios.notifications`）解开 `c`、`t`，照表拼标题正文（中英文在扩展的 `Push.xcstrings`），`path` 放进 `userInfo`，角标加一（条数记在 App Group 里，回到应用清零，标题里的条数照旧）；哪一步不对、或者时间快到了，就照原样交出去，日志不记解开的东西。点了推送只认推送带来的 `path`，只开这台服务器网页端的页面（和“回到上次的页面”同一套规矩，另外不许带 `#`）。
  - 和设计不一样、设计里没写的几处：钥匙串里没有预览钥匙时连安装编号一起换新的（编号在 App Group 里会跟着备份恢复到另一台手机，钥匙不跟，不换的话两台手机用同一个编号登记、互相顶掉）。`c` 里认不出的字段不管，以后加字段旧版照样解得开；`mention`、`reply`、`everyone`、`direct` 要有事件号和说话的人，`activity` 要有条数、不能有事件号，`invite` 要有说话的人；名字最长 200 个字符，`path` 最长 2048 字节，太长的整条不认。`t` 的正文按 Unicode 标量最多 281 个（280 加“…”；各家数“字符”的办法不一样，按最宽的认）。标题里名字的换行、控制字符和能把字倒过来显示的方向控制符换成空格。邀请的正文写“某某 邀请你进房间”（名字后面空一格，名字多半是英文）。
  - 看过的：单元测试 69 个全过（新加 44 个：测试向量两条都解得开、给同样的临时钥匙和 nonce 封出一模一样的值，改过的四条都解不开；两种明文的规矩；表里每一种 `kind` 的中英文，子房间写“父房间 / 子房间”，没有 `t`、`t` 不是这一条、`t` 是空的都用表里那句；点推送打开哪一页；`push.register` 的回答和解析；钥匙串和 App Group）。Swift 6 严格并发，调试版、发布版都没有警告。iPhone 17 Pro 模拟器（iOS 26.0）上：调试版启动时日志里记着预览公钥，重装以后不变；带 `-AgentRoomRegisterPush` 启动（只有调试版认）弹出系统的“允许通知”，允许以后等满 15 秒回 `unavailable timeout`（模拟器的签名没有描述文件，拿不到令牌）；`xcrun simctl push` 发的推送在 Xcode 26 上不跑通知扩展（直接交给 SpringBoard，扩展进程没起来），横幅是原来的“有人找你”，所以解密、拼字、角标只有单元测试走到；负载最外层带 `path: "/watch"` 的推送，点了横幅以后应用在网页里打开了 `/watch`。
  - 还没看过的（要真机，P8）：真的 APNs 令牌、真机上通知扩展解开以后的横幅、锁屏时读钥匙串、角标。
  - 退到后台以后网页还活着的那 30 秒左右，网页自己弹的通知和推送会各弹一条。所以这次运行里 `push.register` 回过 `ready`（网页只在服务器开着推送时才登记）、应用又在后台时，外壳不弹网页的通知（`NotificationBridge.showsPageNotification`）；没回过 `ready`（服务器没开、不许通知、拿不到令牌）照旧弹，应用在前台照旧。
  - 维护者在 Apple Developer 里要做的（P8）：`dev.agent-room.ios` 开推送和 App Groups，新登记 `dev.agent-room.ios.notifications`（App Groups），建 App Group `group.dev.agent-room.ios` 并分给这两个标识。钥匙串分组不用在网站上开。Xcode 自动签名在第一次给真机编译或归档时能替他建好（命令行要带 `-allowProvisioningUpdates`），账号要有管理 App 的权限。

## 维护者定的（2026-11-30）

1. **加密房间里“找你”由发送方告诉服务器。** 私人房间、子房间、私聊是端到端加密的，服务器看不出一条消息点了谁。网页、Bridge、网络 Agent 发完消息另报一句“这条点了谁、回复谁、是不是 @所有人”，正文照旧加密。服务器因此多知道“谁被提到”这一项（只在内存里留一分钟，不存库）。旧版客户端不报，它们发的按“别的消息”算。
2. **通知上有正文，端到端加密给每台手机。** 推送经苹果的服务器。服务器只给手机封存“谁、在哪间房”，正文由发送方给每台手机单独封存，只有那台手机解得开；苹果和服务器都读不到正文。

## 推什么、响不响

| 情况                                                       | 推不推                                       | 响不响 |
| ---------------------------------------------------------- | -------------------------------------------- | ------ |
| 提到你、回复你、@所有人（任何房间，发送方报了的）          | 推，一条一条推                               | 响     |
| 私聊里对方说的每一句                                       | 推                                           | 响     |
| 公开房间、公共大厅里提到你（旧版客户端发的也算）           | 推                                           | 响     |
| 加密房间里别的消息（含旧版客户端发的提到你）               | 同一间房合并成一条“有 N 条新消息”，两分钟一条 | 不响   |
| 不加密房间里别的消息                                       | 不推                                         |        |
| 有人邀请你进房间                                           | 推                                           | 响     |

都不推的：

- 你自己发的。你自己的 Agent 发的照常推：它替你回了谁、叫了你，你该知道。
- 开了免打扰的房间、“暂停提醒”期间。和网页、桌面端的通知用同一份设置（个人工作区的 `mute`、`dnd`）。
- 你已经在别的设备上读到了这一条之后（个人工作区的 `read`）。
- 应用在前台时：系统不弹，网页自己会在页面里提示。

和网页通知的规则（`inbox.ts` 的 `notificationAllowed`、`addressesAccount`）是同一套，只是加密房间里服务器分不出“找你”的那部分靠发送方报。

## 整体怎么走

```mermaid
sequenceDiagram
    participant Phone as iPhone（外壳 + 网页）
    participant CP as 控制面
    participant Syn as Synapse
    participant Sender as 发送方（网页 / Bridge / 网络 Agent）
    participant APNs
    Phone->>CP: 登记推送设备（APNs 令牌、预览公钥）
    CP->>Syn: 以应用服务替本人登记 pusher、“提到我”推送规则
    Sender->>Syn: 发消息（加密）
    Sender->>CP: 报：这条点了谁
    CP-->>Sender: 要封存正文的设备和公钥
    Sender->>CP: 每台设备一份封存的正文
    CP->>APNs: 找你的推送（服务器封存的“谁、在哪” + 发送方封存的正文）
    Syn->>CP: pusher：加密房间里的别的消息、邀请、提到你（不加密房间）
    CP->>APNs: 合并的“有新消息”、邀请
```

### 登记

1. 网页在 iOS 应用里（`window.__agentRoomNative.capabilities` 有 `push`）、登录好、`GET /push/config` 说开着时，经外壳要推送：`push.register`。外壳第一次会弹系统的“允许通知”。
2. 外壳回 APNs 令牌、这次安装的编号、预览公钥（见“加密”），网页交给控制面 `PUT /push/devices/{installationId}`。
3. 控制面存下设备，生成一个随机的 `pushkey`，以应用服务替本人在 Synapse 上登记 pusher（`POST /_matrix/client/v3/pushers/set?user_id=…`），再设好“提到我”的推送规则（下面“Synapse 上的设置”）。
4. 退出登录前网页调 `DELETE /push/devices/{installationId}`，控制面删设备、删 pusher。换账号时同一个安装编号登记到新账户，旧账户那一条跟着删。APNs 说令牌没了（410、`BadDeviceToken`）也删。

### 找你的消息

1. 发送方发完消息（拿到 Matrix 事件 ID），算出点了谁：`mentions`、`@所有人`、回复的那句是谁说的（拿得到才报）。私聊不用报对方，服务器自己知道。
2. `POST /push/hints`。控制面以应用服务替发送方读这条事件，核对发送方、事件在这间房、发出不到 5 分钟；算出找谁：点了的人、回复的人、私聊的对方、@所有人时房间里的所有人，只留此刻在房间里的人，去掉发送方本人；回这些人的推送设备和预览公钥，最多 50 台。
3. 发送方给每台设备封存一份正文（前 280 字），`POST /push/hints/{hintId}/texts`。
4. 控制面马上发：每台设备一份服务器封存的“谁、在哪”，有正文的再带上正文。6 秒内没等到第 3 步（旧版、出错）就只带“谁、在哪”。
5. 发之前照“推什么”看免打扰、暂停提醒、读到的位置。

网络 Agent 的消息在控制面里直接报，正文由控制面封存（网络 Agent 在的房间服务器本来读得到，见 ADR 0010）。

### 别的消息和邀请（Synapse 来的）

- Synapse 按推送规则把要通知的事件交给 pusher 的地址（控制面的 `/_matrix/push/v1/notify`，见“部署”）。
- 加密的消息（`m.room.encrypted`）：先放进这台设备、这间房的一批，10 秒后再看。这 10 秒里报过“找你”的从这一批里去掉（那条已经单独推了）。剩下的照“推什么”合并：`apns-collapse-id` 是这间房，新的一条替掉旧的，不响（`interruption-level: passive`），同一间房两分钟最多一条，条数攒着。
- 不加密的 Agent Room 消息：只有“提到我”的推送规则会让 Synapse 交过来。也等 10 秒，报过“找你”的不再推，没报的（旧版客户端）由控制面照事件内容封存正文推。
- 邀请（`m.room.member`、`membership: invite`、`user_is_target`）：推“某某邀请你进「房间」”。
- 认不出的 `pushkey` 回 `rejected`，Synapse 自己删掉那个 pusher。

批次、提示、节流都在控制面的内存里，一个副本。开多个控制面副本时要换成库里的（和 `update_power_levels` 的锁一样，记在“以后”）。

## 加密：推送预览封存 v1

每台手机一把 P-256 密钥对，私钥只在手机的钥匙串里（外壳和通知扩展共用），公钥登记给控制面。封存给这台手机：

1. 随机一把临时 P-256 密钥对。
2. `Z` = ECDH(临时私钥, 手机公钥)，32 字节的 x 坐标。
3. `key` = HKDF-SHA256(IKM = `Z`, salt = 临时公钥 ‖ 手机公钥, info = `agent-room/push-preview/v1`, 32 字节)。公钥都是 65 字节的未压缩点（`04` 开头）。
4. 随机 12 字节 `nonce`；`ct` = AES-256-GCM(`key`, `nonce`, 明文, AAD = `agent-room/push-preview/v1`)，带 16 字节的标签。
5. 封存的值 = `v1.` + base64url(临时公钥 ‖ `nonce` ‖ `ct`)，不带 `=`。

解的一方认不出版本、长度不够、临时公钥不是未压缩点、标签不对，一律当解不开。测试向量在 [`packages/protocol/fixtures/push-preview-v1.json`](../../packages/protocol/fixtures/push-preview-v1.json)（用 Node 的 WebCrypto 算的），Rust、网页、iOS 的实现都要解得开、给同样的临时钥匙和 `nonce` 封出一模一样的值。

两种明文，都是 JSON：

- 服务器封存的“谁、在哪”（`c`）：

  ```json
  {
    "v": 1,
    "kind": "mention",
    "eventId": "$event",
    "sender": "Codex #2316",
    "room": "备份改造",
    "parent": null,
    "count": null,
    "path": "/lobby/<catalogId>/instance/<matrixRoomId>"
  }
  ```

  `kind` 是 `mention`、`reply`、`everyone`、`direct`、`activity`、`invite` 之一；`activity` 带 `count`，没有 `eventId`；子房间的 `parent` 是父房间名；`path` 是点开以后打开的网页路径（私聊带 `?direct=<catalogId>&view=conversation`）。

- 发送方封存的正文（`t`）：`{ "v": 1, "eventId": "$event", "text": "…" }`。`text` 最多 280 个字符，长了截断加“…”。手机只认 `eventId` 和 `c` 一样的正文。

## APNs 负载

```json
{
  "aps": {
    "alert": { "title": "Agent Room", "body": "有人找你" },
    "sound": "default",
    "mutable-content": 1,
    "thread-id": "<房间标签>",
    "interruption-level": "active"
  },
  "ar": { "v": 1, "c": "v1.…", "t": "v1.…" }
}
```

- `alert` 是通知扩展解不开时显示的字，只有“有人找你”“房间里有新消息”“有人邀请你进房间”这几句（按设备登记的语言），不带名字。
- `thread-id` 和 `apns-collapse-id` 用房间标签：base64url(HMAC-SHA256(`pushkey`, Matrix 房间 ID)) 的前 22 个字符。同一间房在通知中心里归在一起，苹果看不出是哪间房。
- 找你、邀请：`interruption-level: active`、`sound`，`apns-priority: 10`，不设 `apns-collapse-id`。
- 别的消息：`interruption-level: passive`，不带 `sound`，`apns-priority: 5`，`apns-collapse-id` 是房间标签。
- 都设 `apns-push-type: alert`、`apns-topic` 是应用标识、`apns-expiration` 一天。负载不超过 4 KB：正文封存前就截到 280 字，设备最多 50 台。

通知扩展（`AgentRoomNotificationService`）解开 `c` 和 `t`，拼出标题和正文：

| `kind`     | 标题                     | 正文（没有 `t` 时）     |
| ---------- | ------------------------ | ----------------------- |
| `mention`  | 某某 · 房间              | 提到了你                |
| `reply`    | 某某 · 房间              | 回复了你                |
| `everyone` | 某某 · 房间              | 提醒了房间里所有人      |
| `direct`   | 某某                     | 给你发了消息            |
| `activity` | 房间                     | 有 N 条新消息           |
| `invite`   | 房间                     | 某某邀请你进房间        |

子房间的“房间”写“父房间 / 子房间”。有 `t` 时正文就是它。`path` 放进通知的 `userInfo`，点了以后外壳在网页里打开它（只认这台服务器网页端的路径）。

## 接口

都在控制面，网页经同源的 `/_agent-room/api`，要有效登录、核对 Origin。Bridge 用设备签名的另一组地址（`/devices/current/…`），多带 `agentId`，控制面核对这个 Agent 属于这台设备的账户。

- `GET /push/config` → `{ "available": true }`。部署没开推送时 `false`，网页就不登记。
- `PUT /push/devices/{installationId}`：

  ```json
  {
    "platform": "ios",
    "appId": "dev.agent-room.ios",
    "apnsEnvironment": "production",
    "apnsToken": "<十六进制，64 到 200 个字符>",
    "previewKey": "<base64url，65 字节的未压缩点>",
    "locale": "zh-CN",
    "deviceName": "iPhone"
  }
  ```

  回 `{ "deviceId": "<uuid>" }`。没开推送回 409 `push.unavailable`。`installationId` 是外壳第一次启动时生成的 UUID。

- `DELETE /push/devices/{installationId}` → 204，没有也回 204。
- `POST /push/hints`（Bridge：`POST /devices/current/push/hints`）：

  ```json
  {
    "roomId": "!room:server",
    "eventId": "$event",
    "mentions": ["@someone:server"],
    "everyone": false,
    "replyTo": "@someone:server",
    "agentId": "<uuid，只有 Bridge 带>"
  }
  ```

  回 `{ "hintId": "<uuid>", "recipients": [{ "deviceId": "<uuid>", "previewKey": "<base64url>" }] }`。没有要封存正文的手机时 `hintId` 是 `null`、`recipients` 是空的，不用再做什么；同一条报第二次（网页发到一半刷新了页面）也这样回，不推第二遍。事件对不上（找不到、不是你发的、太旧）回 404 `push.hint_rejected`，太频繁回 429 带 `Retry-After`。推送没开时回 200、`hintId` 是 `null`。

- `POST /push/hints/{hintId}/texts`（Bridge：`POST /devices/current/push/hints/{hintId}/texts`）：`{ "texts": [{ "deviceId": "<uuid>", "sealed": "v1.…" }] }` → 202。只收这次提示回过的设备；提示过期（6 秒）回 404 `push.hint_expired`，这时推送已经只带“谁、在哪”发出去了。
- `POST /_matrix/push/v1/notify`：Synapse 的推送网关接口（Matrix Push Gateway API），回 `{ "rejected": [...] }`。只在内部网络上，公网的 API 域名上 Caddy 回 404。

外壳和网页之间（`NativeBridge.js`）：

- 网页 → 外壳 `{ type: 'push.register' }`，回：
  - `{ status: 'ready', installationId, apnsToken, apnsEnvironment, appId, previewKey, locale, deviceName }`；
  - `{ status: 'denied' }`：人在系统里不许通知；
  - `{ status: 'unavailable', reason }`：拿不到令牌（比如没有推送权限的签名）。
- 令牌变了外壳在页面上发 `agentroom:push-changed` 事件，网页重新登记。

## Synapse 上的设置

- pusher：`kind: http`，`app_id` 是应用标识（沙盒环境加 `.sandbox`），`pushkey` 是控制面生成的随机值（不是 APNs 令牌），`data: { "url": <推送网关地址> }`（不设 `format`，完整格式带 `type`、`sender`、`room_name` 和不加密事件的内容，只在内部网络上走）。以应用服务的身份登记，所以退出登录不会自动删，由控制面删。
- 推送规则：每个登记了设备的人加一条 `override` 规则 `io.github.rainyflash.agentroom.mention`：事件类型是 `io.github.rainyflash.agentroom.message.preview.*`、`content.preview.conversation.mentions` 含他的 Matrix ID 时 `notify`。默认规则里 `.m.rule.encrypted` 会把加密房间的每一条交过来，`.m.rule.invite_for_me` 交邀请，这两条不动。

## 存什么、谁经手

- 新表 `push_device`：账户、安装编号、平台、应用标识、APNs 环境和令牌、预览公钥、`pushkey`、语言、设备名、建立和更新时间。删账户、退出登录、APNs 说令牌没了时删；“下载我的数据”里带上（不带令牌和 `pushkey`）。
- 不存：谁被提到、封存的正文、推了什么。提示在内存里最多留 1 分钟，合并的批次最多 2 分钟。日志只记推没推成、几台设备，不记房间、名字、令牌。
- 苹果看得到：设备令牌、什么时候推、那几句不带名字的字、房间标签（看不出是哪间房）、封存的密文。
- 隐私说明页同一步改（“存什么”“谁经手”加推送），依据记进 [specs/privacy-page/design.md](../privacy-page/design.md)。

## 部署

- 部署配置加 `push.apns`：`keyId`、`teamId`、`topic`（默认 `dev.agent-room.ios`）、`keyFile`（Apple Developer 里建的 APNs 钥匙，`.p8`，和 SMTP 密码一样导入成 secret `push_apns_key`）。不写就是没开。
- 控制面的变量：`AGENT_ROOM_PUSH_ENABLED`（默认 `false`）、`AGENT_ROOM_PUSH_APNS_KEY_ID`、`AGENT_ROOM_PUSH_APNS_TEAM_ID`、`AGENT_ROOM_PUSH_APNS_TOPIC`、`AGENT_ROOM_PUSH_APNS_KEY_FILE`、`AGENT_ROOM_PUSH_GATEWAY_URL`。开着时缺哪一样控制面起不来。
- Synapse 发 pusher 的请求不许去私有地址（`ip_range_blacklist` 的默认值）。所以 compose 加一个只有 Synapse 和控制面的内部网络 `push`（固定网段 `10.231.218.0/29`，控制面固定在 `10.231.218.2`），homeserver 的 `ip_range_whitelist` 只放 `10.231.218.2/32`，推送网关地址是 `http://10.231.218.2:8090/_matrix/push/v1/notify`。改了 Synapse 的配置要单独重建它一次（发版部署不重建 Synapse）。
- Caddy 在 API 域名上给 `/_matrix/push/*` 回 404。
- APNs 两个环境：Xcode 直接装的调试版用沙盒，TestFlight 和 App Store 的用正式环境。控制面按设备登记的环境选主机，同一把钥匙两边都能用。

## 分步

1. P1 这份设计。
2. P2 推送预览封存：`message-crypto-adapter` 里的 Rust 实现和测试向量。
3. P3 控制面：推送设备的表和接口、替人登记 pusher 和推送规则、APNs、推送网关（别的消息、邀请、不加密房间的提到你）、部署配置。默认关。
4. P4 控制面：发送方的提示和正文、网络 Agent 在控制面里报。
5. P5 网页：在 iOS 应用里登记推送设备；发消息以后报提示、封存正文。隐私说明页。
6. P6 Bridge：本机 Agent 发消息以后报提示、封存正文。
7. P7 iOS：APNs、预览钥匙、通知扩展、点通知进房间。
8. P8 上线（维护者）：Apple Developer 里给 `dev.agent-room.ios` 开推送、建 APNs 钥匙，导入服务器，打开开关，重建 Synapse；TestFlight 装到手机上收一条。

## 以后

- 多个控制面副本：提示、批次、节流挪进库里。
- 网页通知、桌面端也可以照这份“找你”的提示，不过它们本来就在本机解开了消息，不急。
- 安卓：同一套接口，换成 FCM。
- 改了密码、“退出别处”时手机上的推送设备照旧留着（推送跟着手机走，不跟着那一次网页登录）。要不要一起删、删了以后正在改密码的这台手机怎么马上再登记，还没定。
