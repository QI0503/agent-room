# Agent Room iOS

iPhone 和 iPad 上的 Agent Room。原生外壳里打开网页端（`https://app.agentroom.chat/`），补上系统通知、推送、角标、存文件、系统分享、外链和换服务器。为什么这样做、补了哪几样，见 [设计](../../specs/ios-app/design.md)；推送见 [推送的设计](../../specs/ios-app/push.md)。

## 要什么

- Xcode 26（iOS 26 SDK），最低支持 iOS 17。
- 模拟器要装 iOS 平台：Xcode → Settings → Components，或者 `xcodebuild -downloadPlatform iOS`。
- 改工程描述要 [XcodeGen](https://github.com/yonaskolb/XcodeGen)（`brew install xcodegen`）；只编译、运行不用。

## 编译和运行

```bash
cd apps/ios
open AgentRoom.xcodeproj
```

选 `AgentRoom` 这个 scheme 和一台模拟器，运行。命令行：

```bash
xcodebuild -project AgentRoom.xcodeproj -scheme AgentRoom -destination 'platform=iOS Simulator,name=iPhone 17' build
```

```bash
xcodebuild -project AgentRoom.xcodeproj -scheme AgentRoom -destination 'platform=iOS Simulator,name=iPhone 17' test
```

装到真机用自动签名，团队是工程里写的 `BU45348SS5`，应用标识 `dev.agent-room.ios`，通知扩展 `dev.agent-room.ios.notifications`。别的团队要改 `project.yml` 里的 `DEVELOPMENT_TEAM`、两个标识、App Group 和钥匙串分组，再 `xcodegen generate`。

推送要的授权（`AgentRoom.entitlements`、`AgentRoomNotificationService.entitlements`，由 `project.yml` 生成）：

- 外壳：推送（`aps-environment`，调试版 `development`、发布版 `production`，来自构建设置 `APS_ENVIRONMENT`）、钥匙串分组 `<团队前缀>dev.agent-room.ios.shared`、App Group `group.dev.agent-room.ios`。
- 通知扩展：同一个钥匙串分组和 App Group。预览私钥在钥匙串里两边共用，推送攒下的角标条数和安装编号在 App Group 里。

## 目录

| 路径                                  | 管什么                                                                                                 |
| ------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| `AgentRoom/App`                       | 应用和场景的入口                                                                                       |
| `AgentRoom/Shell/ShellViewController` | 打开网页的那一页：加载、封面、打不开、前后台、颜色                                                     |
| `AgentRoom/Shell/NavigationPolicy`    | 哪些地址留在应用里、哪些交给 Safari 页或系统                                                           |
| `AgentRoom/Shell/ScriptBridge`        | 注入脚本发来的话，只认这台服务器的 https 主框架                                                        |
| `AgentRoom/Shell/FileHandoff`         | 下载和分享交给系统分享面板                                                                             |
| `AgentRoom/Notifications`             | 系统通知、点通知、角标；向系统要 APNs 令牌（`PushRegistrar`）、点了推送打开哪一页（`PushedPage`）      |
| `AgentRoom/Server`                    | 连哪台服务器、回到上次的页面                                                                           |
| `AgentRoom/Resources/NativeBridge.js` | 在页面脚本之前注入：补 `Notification`、`navigator.share`，报页面的底色，`capabilities` 里写着 `push`   |
| `AgentRoom/Resources/Settings.bundle` | iOS“设置 → Agent Room”里的服务器                                                                       |
| `Shared`                              | 外壳和通知扩展都编进去的：推送预览封存 v1、解推送的两段明文、拼标题正文、钥匙串和 App Group            |
| `AgentRoomNotificationService`        | 通知服务扩展：解开推送、换上标题和正文、带上要打开的路径、角标加一；`Push.xcstrings` 是通知上的中英文  |
| `AgentRoomTests`                      | 不碰 WebKit 的那部分的单元测试；推送预览的测试向量是 `packages/protocol/fixtures/push-preview-v1.json` |

## 改的时候

- 改了 `project.yml`、加删了文件，在 `apps/ios` 下跑 `xcodegen generate`，生成的 `AgentRoom.xcodeproj` 一起提交。
- 界面上的字中英文一起改：`Localizable.xcstrings`、`InfoPlist.xcstrings`、`Settings.bundle` 里的两份 `Root.strings`。
- 注入的脚本能做的事只加不会伤人的：弹通知、分享、报颜色。别让网页经它读文件、开别的协议、拿原生的凭据。
- 调试版的网页能用 Mac 上 Safari 的“开发”菜单检查（`isInspectable`），页面的报错和警告也转进系统日志：

```bash
xcrun simctl spawn booted log stream --predicate 'subsystem == "dev.agent-room.ios"'
```

- 应用图标和启动画面的标志照 `apps/web/public/agent-room-mark.svg` 画，换标志时一起换 `Assets.xcassets` 里的几张图。
- 通知扩展里解开的名字和正文不进日志；日志只记“解不开”“没有钥匙”这样的话。

## 在模拟器里发一条推送

`xcrun simctl push` 能把一条推送直接交给模拟器里的应用，不经过苹果、不用控制面。Xcode 26（iOS 26 模拟器）上它不跑通知扩展：通知照负载里的 `aps.alert` 原样弹出来（“有人找你”），解密、拼字、角标只有单元测试和真机走得到。点通知打开哪一页能在模拟器里试。

1. 允许通知：调试版带 `-AgentRoomRegisterPush` 启动，外壳不经网页登记一次，系统会问能不能通知，点“允许”。结果记进系统日志（`push.register ready sandbox`，或者 `unavailable` 加原因）。模拟器用的是不带描述文件的签名，多半拿不到 APNs 令牌，等满 15 秒报 `unavailable timeout`，这是对的。

   ```bash
   xcrun simctl launch booted dev.agent-room.ios -AgentRoomRegisterPush
   xcrun simctl spawn booted log show --last 2m --style compact \
     --predicate 'subsystem == "dev.agent-room.ios" AND category == "push"'
   ```

   同一段日志里还有这台模拟器上的预览公钥（`push preview key …`，只有调试版记）。照 [推送的设计](../../specs/ios-app/push.md) 的“加密：推送预览封存 v1”给它封 `c` 和 `t`，就是真机上通知扩展要解的负载。

2. 先把应用退到后台（前台时系统不弹），再发：

   ```bash
   xcrun simctl launch booted com.apple.mobilesafari
   xcrun simctl push booted dev.agent-room.ios payload.json
   ```

3. 试点通知打开哪一页：推送的 `userInfo` 就是整个负载，在负载最外层写上 `path`，就是通知扩展解开以后放进去的样子。点横幅，应用在网页里打开它；不是这台服务器网页端的页面（带 `#`、`//` 开头、登录回调、`/join`）不打开。

   ```json
   {
     "aps": { "alert": { "title": "Agent Room", "body": "有人找你" }, "sound": "default" },
     "path": "/watch"
   }
   ```

真机上的负载长这样，`mutable-content` 是 1 通知扩展才会跑：

```json
{
  "aps": {
    "alert": { "title": "Agent Room", "body": "有人找你" },
    "sound": "default",
    "mutable-content": 1,
    "thread-id": "AbCdEfGhIjKlMnOpQrStUv"
  },
  "ar": { "v": 1, "c": "v1.…", "t": "v1.…" }
}
```

解开了，横幅上是“某某 · 父房间 / 子房间”和正文；解不开（封给了别的钥匙、格式不对、钥匙串里没有钥匙）就是原来那句“有人找你”。
