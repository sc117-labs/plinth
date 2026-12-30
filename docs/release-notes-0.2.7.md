# Plinth 0.2.7 — release notes

[Changes since 0.2.6 · 相对 0.2.6 的 10 项提交](https://github.com/sc117-labs/plinth/compare/2a4ca1c65d9d667bc36e22e5469f2ccc41ead6db...7f7906cc01b21c2a64e44831c0ca8bd8ca2f976c)

## English

**Pi Agent (Beta)**

- **Pi Agent mode in chat.** Non-temporary conversations can switch between Chat and Pi Agent (Beta) while idle; temporary conversations cannot use Pi in this version. Pi supports local models only and requires a model context of at least 8192 tokens; cloud targets are refused with an explanation ([#750](https://github.com/sc117-labs/plinth/pull/750), [#758](https://github.com/sc117-labs/plinth/pull/758)).
- **On-demand component download.** The pinned Pi v1.12.0 component (about 62 MB on Windows x64) is downloaded only when you click Download, with progress and cancel; its size and SHA-256 are verified before installation, and Settings can show the version or uninstall it. Nothing is downloaded by default ([#748](https://github.com/sc117-labs/plinth/pull/748), [#758](https://github.com/sc117-labs/plinth/pull/758)).
- **Local isolated host and model bridge.** Pi runs as a per-conversation RPC child process with an isolated agent directory and a loopback-only model bridge. Sessions are rebuilt from the conversation store, and stopping/closing ends the child process tree ([#750](https://github.com/sc117-labs/plinth/pull/750)).
- **Read-only tools and confirmation gate.** Only `read` and `ls` are enabled. Reads inside the working folder run directly; reads outside it, path traversal and links pointing outside open a confirmation dialog with the full input, defaulting to Cancel. An allowed outside call can be remembered for this conversation and working folder and revoked above the composer. `write`, `edit`, `bash`, `grep` and `find` are not enabled. This is not a system sandbox: Pi and other programs can still read other files and use the network. Tool results over 20 KiB or 2000 lines are truncated with a note; project instruction files are listed as untrusted paths only ([#760](https://github.com/sc117-labs/plinth/pull/760)).
- **Working folder.** Pi conversations show a working folder, defaulting to a managed empty folder; another folder can be chosen and saved per conversation ([#758](https://github.com/sc117-labs/plinth/pull/758)).

**Web search tools**

- **Tools page, settings and confirmation.** Ordinary chat conversations get a tools menu with a web-search switch, per-conversation Brave Search API or Bocha settings, and a confirmation dialog with the full query and result destination. Cancel is the default; Enter/Esc cancel; an allowed call can be remembered for the conversation and revoked. Tool cards show waiting, running, done, failed, denied, stopped and interrupted states, with results as plain text. MCP is not included yet ([#741](https://github.com/sc117-labs/plinth/pull/741), [#743](https://github.com/sc117-labs/plinth/pull/743)).

**Ordinary chat queue and Esc stop**

- **Queue while generating and stop with Esc.** In ordinary chat, pressing Enter while a reply or summary is being written queues the current text and attachments above the composer; one queued item is sent after the current turn ends normally, and queued items return to the composer on stop, error or refusal. Esc stops generation like the Stop button, after open dialogs and menus take priority and ignoring IME composition. The queue is per conversation view only; interjection into Pi Agent is not included ([#755](https://github.com/sc117-labs/plinth/pull/755)).

**Other changes**

- **Strata Control packages.** VERSION-only Control bundles from 0.1.95+ without `BUNDLE.json` are accepted with version checks while older bundles stay supported ([#747](https://github.com/sc117-labs/plinth/pull/747)).
- **Library move with in-tree relative symlinks.** Relative symlinks whose targets stay inside the moved managed trees are kept on a library move; links escaping the root or resolving into unmanaged folders are refused ([#753](https://github.com/sc117-labs/plinth/pull/753)).
- Local test documentation now builds the `fake_engine` example before running `plinth-engines` tests ([#752](https://github.com/sc117-labs/plinth/pull/752)); `thiserror` dependency updated to 2.0.27 ([#759](https://github.com/sc117-labs/plinth/pull/759)).

**Known limits**

- After switching libraries, the old instance list's stop button can still act on a same-named instance in the new library; verify the current library and instance before stopping ([#731](https://github.com/sc117-labs/plinth/issues/731)).
- Links that resolve through an unmanaged intermediate directory can still dangle after a library move ([#754](https://github.com/sc117-labs/plinth/issues/754)).
- Pi Agent is Beta: local models only, read-only `read`/`ls` tools, confirmation for paths outside the working folder, remembered grants tied to the conversation and working folder, and not a system sandbox. Temporary conversations cannot use Pi; cloud services are not connected by Pi.
- Not tested: real Pi component download/install/run on Linux; macOS build (none); arm64; Windows installer install/overwrite or in-app update; real GPU inference; real cloud service models or live third-party search services; real SMB/UNC links with Pi; the native folder picker in a packaged app window. Linux packages are unsigned; the Windows installer has no Authenticode signature.

## 中文

**Pi Agent（测试版）**

- **聊天页 Pi Agent 模式。** 非临时对话在空闲时可以在 Chat 与 Pi Agent（测试版）之间切换；临时对话本版不能使用 Pi。Pi 只支持本机模型，并要求模型上下文至少 8192 个 token；云端目标会说明原因并拒绝（[#750](https://github.com/sc117-labs/plinth/pull/750)、[#758](https://github.com/sc117-labs/plinth/pull/758)）。
- **按需下载组件。** 固定的 Pi v1.12.0 组件（Windows x64 约 62 MB）只有点击下载才会开始，带进度和取消；安装前核对精确大小与 SHA-256，设置页可查看版本或卸载。默认不下载任何内容（[#748](https://github.com/sc117-labs/plinth/pull/748)、[#758](https://github.com/sc117-labs/plinth/pull/758)）。
- **本机隔离宿主与模型桥。** Pi 按对话启动 RPC 子进程，使用隔离的 agent 目录和只绑定回环的本机模型桥；会话从对话库重建，停止或关闭会结束整棵子进程树（[#750](https://github.com/sc117-labs/plinth/pull/750)）。
- **只读工具与确认闸。** 只启用 `read` 和 `ls`。工作目录内的读取直接执行；目录外读取、路径穿越和指向目录外的链接都会弹出确认框并显示完整输入，默认取消。本次对话和工作目录内允许的外侧调用可以记住授权，也可在输入框上方撤销；不启用 `write`、`edit`、`bash`、`grep`、`find`。这不是系统沙箱，Pi 和其他程序仍能读取其他文件和使用网络。工具结果超过 20 KiB 或 2000 行会截断并注明；项目说明文件只列出不可信路径（[#760](https://github.com/sc117-labs/plinth/pull/760)）。
- **工作目录。** Pi 对话显示工作目录，默认是受管空目录；也可以选择其他目录并按对话保存（[#758](https://github.com/sc117-labs/plinth/pull/758)）。

**联网搜索工具**

- **工具页、设置与确认框。** 普通聊天增加工具菜单和联网搜索开关，按对话配置 Brave Search API 或博查，并弹出确认框显示完整查询和结果去向。默认取消，回车/Esc 也取消；允许的调用可在本次对话内记住并撤销。工具卡片显示等确认、运行中、完成、失败、拒绝、停止和中断状态，结果按纯文本显示。MCP 暂未包含（[#741](https://github.com/sc117-labs/plinth/pull/741)、[#743](https://github.com/sc117-labs/plinth/pull/743)）。

**普通聊天排队与 Esc 停止**

- **生成中回车排队、Esc 停止。** 普通聊天在回答或总结正在生成时，按回车会把当前文字和附件排队显示在输入框上方；当前回合正常结束后逐条发送，停止、失败或拒绝时排队内容退回输入框。Esc 与停止按钮一样停止生成，但先让已打开的对话框和菜单处理，输入法组词时不触发。队列只属于当前对话页面；不包含对 Pi Agent 的插话（[#755](https://github.com/sc117-labs/plinth/pull/755)）。

**其他改动**

- **Strata Control 包。** 接受 0.1.95+ 只有 VERSION、没有 `BUNDLE.json` 的 Control 包并做版本校验，旧包继续支持（[#747](https://github.com/sc117-labs/plinth/pull/747)）。
- **模型库迁移保留树内相对符号链接。** 指向被迁移受管目录内部的相对链接在迁移后保留；跳出根目录或指向未受管子目录的链接会被拒绝（[#753](https://github.com/sc117-labs/plinth/pull/753)）。
- 本地测试文档改为先构建 `fake_engine` 示例再跑 `plinth-engines` 测试（[#752](https://github.com/sc117-labs/plinth/pull/752)）；`thiserror` 依赖更新到 2.0.27（[#759](https://github.com/sc117-labs/plinth/pull/759)）。

**已知限制**

- 切换模型库后，旧实例列表里的停止按钮仍可能操作新库中的同名实例；停止前请核对当前模型库和实例（[#731](https://github.com/sc117-labs/plinth/issues/731)）。
- 经由未受管中间目录解析的链接在模型库迁移后仍可能悬空（[#754](https://github.com/sc117-labs/plinth/issues/754)）。
- Pi Agent 为测试版：仅本机模型，工具只读 `read`/`ls`，未授权目录外需确认，本次对话和工作目录记住授权后免逐次确认，非系统沙箱；临时对话不能使用 Pi；不连接云端服务。
- 未测：Linux 上真实 Pi 组件下载/安装/运行；macOS 构建（无）；arm64；Windows 安装器安装/覆盖升级或应用内更新；真实 GPU 推理；真实云端服务模型或真实第三方搜索服务；真实 SMB/UNC 链接配合 Pi；打包应用窗口里的系统文件夹选择对话框。Linux 包未签名；Windows 安装包没有 Authenticode 签名。
