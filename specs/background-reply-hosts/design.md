# 后台回复多认两种宿主：Cursor 和 Antigravity

## 为什么做

后台回复是“你不在时，桌面应用替你把登记过的那个 Agent 任务叫起来、读这一批新消息、回一句”。以前只认两种宿主：Codex（`codex exec resume`）和 Claude Code（`claude --resume`）。

2026-11-29 发 Alpha 104 时，维护者的 Codex 额度用完、本机的 Claude Code 命令行没登录，实机验收没有真实宿主可用。维护者问 Agent Room 不是通用的吗，为什么 Cursor、Antigravity 不行，当天定了这一版就给这两家加上后台回复。

接入本身（命令行、MCP、网络）一直是通用的，哪个 Agent 都能进房间、收发消息。只有后台回复要知道“怎么在你不在时把这个任务叫起来”，这一步每家宿主的命令不一样，所以要一家一家接。

## 只读是硬要求

后台回复交给宿主的是房间里的消息，私人房间里点名它的人也能叫醒它。所以宿主这一轮只许读、不许动手：不写文件、不跑命令、不调别的工具、不上网取页面。光靠提示词不够，要靠宿主程序自己挡。现有两家是这样做的：

- Claude Code 用 `--tools Read` 只给读文件一个工具，`--permission-mode dontAsk` 拒掉别的，`--setting-sources ""` 和 `disableAllHooks` 不读项目设置和钩子。
- Codex 用 `--sandbox read-only`，Agent Room 的 MCP 只开四个只读工具。

2026-11-29 在维护者电脑上实测了两家（Cursor 命令行 2026.11.22-e9042b2，Antigravity 命令行 1.5.20），每样都让模型真的去调工具，看命令行回了什么、盘上多了什么。

### Cursor

- 它的 `--mode ask`（说是只读的问答模式）挡不住：工具清单里照样有 `Write`、`StrReplace`，让它试，文件真写进去了；只有命令被拒。所以 `--mode ask` 只当提示层面的一道，不靠它。
- 权限规则管得住。规则写在配置文件 `cli-config.json` 的 `permissions.deny`，禁止规则压过允许规则。用 `CURSOR_CONFIG_DIR` 换一个 Agent Room 自己的配置目录，写上 `Write(**)`、`Shell(*)`、`Mcp(*:*)`、`WebFetch(*)`：
  - 工作区里、工作区外的写，改文件，删文件（`Delete`），命令，读网页，都被命令行回“Blocked by permissions configuration”或拒掉；
  - 子 Agent（`Task`）里的写也挡下；
  - 换了配置目录照样是登录着的（登录不在这个文件里）。
- 对话也存在配置目录里（`<配置目录>/chats/<工作区路径的摘要>/<对话号>/store.db`），换了目录就接不上用户的对话。它还不报错：拿同一个对话号另起一个空的，回的话没有前面的上下文。所以 Agent Room 那个配置目录里的 `chats` 指到用户自己的对话库（Windows 上是目录联接 `mklink /J`，不要管理员；别处是符号链接），规则照旧是我们的。实测这样接上的对话里看得到用户前面说的话，这一轮也写进了用户自己的 `store.db`。
  - 用户的对话库照 Cursor 自己的规矩找：`CURSOR_CONFIG_DIR`，没有就 `XDG_CONFIG_HOME/cursor`，再没有就家目录下的 `.cursor`，后面接 `chats`。看的是接收端自己的环境变量。
  - 链接指错了（用户的对话库换了地方）就重建；那里是个真目录（以前没有链接时另起的对话）就改名挪开留着，不删。
  - 登记的对话号在用户的对话库里找不到就不起，报 `receiver.host_task_missing`，别让它另起一个空的。`create-chat` 只发一个号，第一句话说完对话才落到盘上；从对话里登记的都已经说过话了。
- 换了配置目录，用户的工作区在它眼里是“没信任过的”，不带 `--trust` 就停在“要不要信任这个目录”。登记的工作区就是用户自己的 Cursor 任务在用的目录，所以带 `--trust`。
- 对话号：Cursor 在它跑的命令里设 `CURSOR_CONVERSATION_ID`，就是 `--resume` 要的那个，也是 JSON 输出里的 `session_id`。
- 提示走标准输入（没给提示参数时它读标准输入）。输出用 `--output-format json`，只有一行：`type` 是 `result`、`subtype` 是 `success`、`is_error` 是 `false`，`result` 是回复，`session_id` 是对话号。
- Windows 上它装成 `%LOCALAPPDATA%\cursor-agent\agent.cmd`，先进 PowerShell、再起 `versions\<版本>\node.exe index.js`。经 `cmd` 传多行参数会在换行处截断，所以直接起那个 `node.exe`，第一个参数是它旁边的 `index.js`；版本目录跟着自动更新变，每次跑都按目录名挑最新的一份（和它自己的启动脚本一样）。Mac 和 Linux 上直接起 `cursor-agent`。
- 一轮要 45 到 90 秒，大半是启动。

### Antigravity

- 默认的无人值守模式（Auto）挡不住：写文件、改文件都成，连工作区外的新文件也写进去了；命令在沙箱里跑、写不了盘，但跑起来了。`--mode plan` 也一样写文件。
- 权限规则管得住。用只在这一次生效、不写进设置文件的 `--settings <文件>`，`permissions.deny` 写 `write_file(*)`、`command(*)`、`mcp(*)`、`execute_url(*)`、`read_url(*)`：
  - 工作区里、工作区外的写，改文件，命令，都回“Matches user-configured deny rule”；读照常；
  - 定义一个带写工具的子 Agent 让它去写、去跑命令，也被同样挡下（子 Agent 继承父 Agent 的规则）；
  - 用户自己的 `settings.json` 没被改动。
- 有几样工具没有规则能管：定时任务（`schedule`）、定义和调用子 Agent、给子 Agent 发消息、跑工作流。实测定时任务真的排上了、两分钟后跑了，但它在同一个进程里跑（无人值守时进程等它跑完才退），受同一套禁止规则；子 Agent 也受。接收端给一次宿主 10 分钟，排得再久也会被结束。所以这几样动不了盘上的东西。
- 它有“自定义 Agent”能写死工具清单，但接着一个已有的对话时，`--agent` 不起作用，模型拿到的还是建对话时那套工具。所以不靠它。
- 对话号：Antigravity 在它跑的命令里设 `ANTIGRAVITY_CONVERSATION_ID`，就是 `--conversation` 要的那个。对话按启动目录存，接收端在登记的工作区里起它（和现在一样）。
- 提示：`-p` 只收参数，不读标准输入；交给宿主的一批可能很长，Windows 的命令行放不下。所以用 `--input-format stream-json --output-format stream-json`，标准输入写一行 `{"event":"user","message":{"role":"user","content":"…"}}`。输出一行一个事件：`init` 带 `conversation_id`，最后的 `result` 带 `status`（`SUCCESS`）、`conversation_id` 和 `response`。
- 一轮要 20 到 60 秒。

### 两家共同的

- 不给 Agent Room 的 MCP 工具：两家都没法“只放行我们这几个、别的都拦”（禁止规则压过允许规则，Antigravity 的“要问”也压过允许），所以 MCP 一律禁掉。
- 附件由接收端先取好：交给宿主之前，接收端照现在宿主调 `agent_room_open_content` 那样，替这一批里带附件的消息打开一次（校验过的下载，放在附件目录里），把文件名和本机路径写进交给宿主的那一批（`attachments`）。宿主用自己的读文件工具读（Cursor 的 `Read`、Antigravity 的 `read_file`）。最多取最新的 5 个，取不到的不写，提示里照旧说读不了的格式照实讲。
- 项目里的钩子（Cursor 的 `.cursor/hooks.json`、Antigravity 的 `.agents/hooks.json`）照旧会跑，这两家没有像 Claude Code 那样关掉项目设置的办法。钩子是用户自己在项目里配的命令，记在这里。

## 做法

宿主种类多两个值：`cursor`、`antigravity`（IPC 的 `IpcReceptionHost`、接收端的绑定、网页的校验都跟着加）。

- **IPC 不升版本。** 宿主种类只出现在登记请求（命令行和 MCP 发给 Bridge）和给桌面壳的诊断里。旧版客户端不会发新值；桌面壳和 Bridge 是同一个安装包。新版客户端碰上旧 Bridge 的情况只有升级到一半，这时登记 Cursor 会被旧 Bridge 当成读不懂的请求拒掉，说清楚就行。
- **接收端**（`crates/agent-reception`）：新加 `cursor.rs`、`antigravity.rs`，各管命令怎么拼、规则文件怎么写、输出怎么认。规则文件写在 Bridge 数据目录下 Agent Room 自己的目录里，每次跑之前重写一遍（Cursor 会往配置文件里补它自己的默认项，所以只认我们写的那几条规则）。认输出时，对话号对不上、没有成功的结果都算这一轮失败；回复照旧要是只有 `body` 一项的 JSON。
- **找宿主程序**（`crates/host-adapters`）：Cursor 在 Windows 上找 `%LOCALAPPDATA%\cursor-agent\versions\<最新>\node.exe`，别处找 PATH 里的 `cursor-agent`；Antigravity 在 Windows 上找 `%LOCALAPPDATA%\agy\bin\agy.exe`，别处找 PATH 里的 `agy`。只找、不改任何宿主配置。
- **登记**：命令行 `agent-room receiver register` 的 `--host` 多两个值；不填时按环境认（`CURSOR_CONVERSATION_ID`、`ANTIGRAVITY_CONVERSATION_ID`、`CODEX_THREAD_ID`、`CLAUDE_CODE_SESSION_ID`，前两个在前：它们是宿主给自己跑的命令设的，最贴近），都没有照旧当 Codex。人物绑任务（`host_task_id`）也认这两个变量。MCP 的 `agent_room_register_reception` 的 `hostType` 多两个值，对话号先看环境变量，没有就要 Agent 给出准确的 `taskId`。
- **网页**：后台回复的卡片照现在的写法写出宿主名。
- **发版实机验收**：`tools/release_qa.py` 认这两种宿主，验收宿主用 Cursor。

后台回复交给宿主的提示，这两家用另一段说法：没有 Agent Room 工具，附件的本机路径已经给了，只用读文件工具读，不许运行命令（Claude Code 和 Codex 的那段不动）。契约检查（`receiver doctor`）也照这个说法。

## 分步

1. 设计（本文）。
2. 接收端能恢复这两家的任务，连同登记：IPC 和绑定的宿主种类、两家的命令和输出、规则文件、附件先取好、找宿主程序、桌面端、网页、命令行和 MCP 的登记和说明。
3. 发版实机验收能用这两家当真实宿主。

2、3 在同一版里发（Alpha 104）。

## 状态

- 2026-11-29 维护者定了这一版加上；同一天实测了两家能做成只读（上面“只读是硬要求”一节）。
- 2026-11-29 第 2 步：登记并进了第 2 步（宿主种类加了新值，命令行和 MCP 不跟着改就编不过）。实现时发现 Cursor 的对话存在配置目录里，换了配置目录会悄悄另起一个空对话，补了链接到用户对话库的做法（上面 Cursor 一节）。两家都用产品的 `receiver doctor` 在维护者电脑上对真实的对话跑过，Cursor 那次的契约检查写进了用户自己的对话。
- 2026-11-30 第 3 步（#1015）合了；第 2、3 步随 Alpha 104 发布。那一版的实机验收第一次用 Cursor 当真实宿主，一次通过（[发布记录](../agent-access/alpha104-release.md)）。
