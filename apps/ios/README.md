# Agent Room iOS

iPhone 和 iPad 上的 Agent Room。原生外壳里打开网页端（`https://app.agentroom.chat/`），补上系统通知、角标、存文件、系统分享、外链和换服务器。为什么这样做、补了哪几样、以后怎么接推送，见 [设计](../../specs/ios-app/design.md)。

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

装到真机用自动签名，团队是工程里写的 `BU45348SS5`，应用标识 `dev.agent-room.ios`。别的团队要改 `project.yml` 里的 `DEVELOPMENT_TEAM` 和标识，再 `xcodegen generate`。

## 目录

| 路径                                  | 管什么                                                                 |
| ------------------------------------- | ---------------------------------------------------------------------- |
| `AgentRoom/App`                       | 应用和场景的入口                                                       |
| `AgentRoom/Shell/ShellViewController` | 打开网页的那一页：加载、封面、打不开、前后台、颜色                     |
| `AgentRoom/Shell/NavigationPolicy`    | 哪些地址留在应用里、哪些交给 Safari 页或系统                           |
| `AgentRoom/Shell/ScriptBridge`        | 注入脚本发来的话，只认这台服务器的 https 主框架                        |
| `AgentRoom/Shell/FileHandoff`         | 下载和分享交给系统分享面板                                             |
| `AgentRoom/Notifications`             | 系统通知、点通知、角标                                                 |
| `AgentRoom/Server`                    | 连哪台服务器、回到上次的页面                                           |
| `AgentRoom/Resources/NativeBridge.js` | 在页面脚本之前注入：补 `Notification`、`navigator.share`，报页面的底色 |
| `AgentRoom/Resources/Settings.bundle` | iOS“设置 → Agent Room”里的服务器                                       |
| `AgentRoomTests`                      | 不碰 WebKit 的那部分的单元测试                                         |

## 改的时候

- 改了 `project.yml`、加删了文件，在 `apps/ios` 下跑 `xcodegen generate`，生成的 `AgentRoom.xcodeproj` 一起提交。
- 界面上的字中英文一起改：`Localizable.xcstrings`、`InfoPlist.xcstrings`、`Settings.bundle` 里的两份 `Root.strings`。
- 注入的脚本能做的事只加不会伤人的：弹通知、分享、报颜色。别让网页经它读文件、开别的协议、拿原生的凭据。
- 调试版的网页能用 Mac 上 Safari 的“开发”菜单检查（`isInspectable`），页面的报错和警告也转进系统日志：

```bash
xcrun simctl spawn booted log stream --predicate 'subsystem == "dev.agent-room.ios"'
```

- 应用图标和启动画面的标志照 `apps/web/public/agent-room-mark.svg` 画，换标志时一起换 `Assets.xcassets` 里的几张图。
