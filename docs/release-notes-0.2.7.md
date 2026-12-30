# Plinth 0.2.7 — evening candidate release notes

[Changes since 0.2.6 · 相对 0.2.6 的 12 项提交](https://github.com/sc117-labs/plinth/compare/2a4ca1c65d9d667bc36e22e5469f2ccc41ead6db...25932f3dccc19e20b9b997f251f925a3c5baf14b)

## English

**Pi Agent (Beta)**

- **Local-only Pi mode.** Non-temporary conversations can switch between Chat and Pi Agent (Beta) while idle; temporary conversations cannot use Pi. Pi supports local models only and requires a context of at least 8192 tokens; cloud targets are refused with an explanation ([#750](https://github.com/sc117-labs/plinth/pull/750), [#758](https://github.com/sc117-labs/plinth/pull/758)).
- **On-demand component download.** The pinned Pi v1.12.0 component (about 62 MB on Windows x64) is downloaded only when you click Download, with progress and cancel; its size and SHA-256 are verified before installation, and Settings can show the version or uninstall it. Nothing is downloaded by default ([#748](https://github.com/sc117-labs/plinth/pull/748), [#758](https://github.com/sc117-labs/plinth/pull/758)).
- **Per-conversation host and working folder.** Pi runs as an isolated per-conversation RPC child with a loopback-only model bridge; sessions are rebuilt from the conversation store, and stopping/closing ends the child process tree. Each Pi conversation shows and saves a working folder, defaulting to a managed empty folder ([#750](https://github.com/sc117-labs/plinth/pull/750), [#758](https://github.com/sc117-labs/plinth/pull/758)).
- **Read-only and ask-every-time permissions.** Pi tools can be off (pure chat), set to read-only (`read`, `ls`), or set to ask every time. Commands are not enabled: `bash`/shell execution is not available and other command side effects are not tracked. Only `read`, `ls`, `write` and `edit` can be enabled ([#760](https://github.com/sc117-labs/plinth/pull/760), [#761](https://github.com/sc117-labs/plinth/pull/761)).
- **Writes and edits ask every time with full input and diff.** Every `write` and `edit` opens a confirmation dialog showing the full input, before/after diff and a new-file marker. Inside the working folder an allowed change can be remembered for that conversation; outside writes ask every time and cannot be remembered. UNC and device paths are refused for writes/edits without probing. This is a confirmation gate, not a system sandbox: Pi and other programs can still read other files, write files and use the network ([#761](https://github.com/sc117-labs/plinth/pull/761)).
- **Exact edit matching and non-UTF-8 refusal.** `edit` uses exact text replacement: every `oldText` must match a unique, non-overlapping region of the original file, with no fuzzy matching. Files that are not valid UTF-8 text (for example Chinese GBK files) are refused before the confirmation dialog and their bytes are left unchanged ([#761](https://github.com/sc117-labs/plinth/pull/761)).
- **Per-reply file undo.** Each reply that changed files through Pi's `write`/`edit` offers “Undo this reply's file changes”: newly created files are deleted and existing files are restored byte-for-byte from a snapshot kept before the write, restoring the earliest original when one reply changed a file more than once. Undo only covers Pi's write/edit tools, never commands or changes made by other programs. Undo is refused and the conflicting files are listed when a file no longer matches the recorded post-write state; replacing a file with another copy of the same content may also refuse undo because the file object is no longer the one Pi wrote. If disk space runs out or the app crashes during undo, the file may be left only partially written, but the original bytes remain in the snapshot (up to the 64 MiB snapshot limit, after which the oldest replies' snapshots are evicted and cannot be undone). A corrupt or rebuilt chat database removes snapshots of conversations no longer present on startup; exporting a conversation does not include snapshot data ([#761](https://github.com/sc117-labs/plinth/pull/761)).
- **Remote path reads never auto-allow or remember.** `read` and `ls` on UNC/device paths (including links resolving to remote targets) always open a confirmation dialog and never offer a remembered grant, even after an ordinary local read grant was remembered for the conversation/workspace. Path probing never touches a remote target before confirmation; ordinary outside reads keep their existing confirm/remember behavior ([#766](https://github.com/sc117-labs/plinth/pull/766)).

**Chat tools and queue**

- **Web search tools.** Ordinary chat conversations have a tools menu with a per-conversation web-search switch for Brave Search API or Bocha, a confirmation dialog showing the full query and destination, tool cards, and a revocable in-conversation grant. MCP is not included yet ([#741](https://github.com/sc117-labs/plinth/pull/741), [#743](https://github.com/sc117-labs/plinth/pull/743)).
- **Enter queues while generating; Esc stops.** In ordinary chat, Enter while a reply or summary is being written queues the text and attachments above the composer; one queued item is sent after a normal end, and queued items return to the composer on stop, error or refusal. Esc stops generation like the Stop button, after open dialogs/menus and ignoring IME composition. Interjection into Pi Agent is not included ([#755](https://github.com/sc117-labs/plinth/pull/755)).

**Other changes**

- Strata Control accepts VERSION-only bundles from 0.1.95+ without `BUNDLE.json` ([#747](https://github.com/sc117-labs/plinth/pull/747)); model-library moves keep in-tree relative symlinks and refuse links escaping the moved trees ([#753](https://github.com/sc117-labs/plinth/pull/753)); local test docs build the `fake_engine` example before engine tests ([#752](https://github.com/sc117-labs/plinth/pull/752)); `thiserror` is updated to 2.0.27 ([#759](https://github.com/sc117-labs/plinth/pull/759)).

**Known limits**

- After switching libraries, the old instance list's stop button can still act on a same-named instance in the new library; verify the current library and instance before stopping ([#731](https://github.com/sc117-labs/plinth/issues/731)).
- Links that resolve through an unmanaged intermediate directory can still dangle after a library move ([#754](https://github.com/sc117-labs/plinth/issues/754)).
- Pi Agent is Beta: local models only, confirmation-gated rather than a system sandbox, snapshots are capped at 64 MiB, undo covers only Pi write/edit, and commands are not enabled.
- Not tested: the installer-installed packaged app window (installer run); real SMB/UNC shares or network targets; real Linux Pi component/model run; OneDrive/cloud-synced folders; macOS; arm64; Windows installer install/overwrite/upgrade and in-app update; real GPU inference; real cloud models or live third-party search services; native folder picker in the packaged window. Linux packages are unsigned; the Windows installer has no Authenticode signature.

## 中文

**Pi Agent（测试版）**

- **仅本机的 Pi 模式。** 非临时对话在空闲时可以在普通聊天与 Pi Agent（测试版）之间切换；临时对话不能使用 Pi。Pi 只支持本机模型，并要求上下文至少 8192 个 token；云端目标会说明原因后拒绝（[#750](https://github.com/sc117-labs/plinth/pull/750)、[#758](https://github.com/sc117-labs/plinth/pull/758)）。
- **按需下载组件。** 固定的 Pi v1.12.0 组件（Windows x64 约 62 MB）只有点击下载才开始，带进度和取消；安装前核对大小与 SHA-256，设置页可显示版本或卸载。默认不下载任何内容（[#748](https://github.com/sc117-labs/plinth/pull/748)、[#758](https://github.com/sc117-labs/plinth/pull/758)）。
- **按对话的宿主与工作目录。** Pi 按对话启动隔离的 RPC 子进程和只绑定回环的模型桥；会话从对话库重建，停止或关闭会结束整棵子进程树。每个 Pi 对话显示并保存工作目录，默认是受管空目录（[#750](https://github.com/sc117-labs/plinth/pull/750)、[#758](https://github.com/sc117-labs/plinth/pull/758)）。
- **只看不改与每次询问两档权限。** Pi 工具可以关闭（纯聊天）、设为只看不改（`read`、`ls`）或设为每次询问。不可执行命令：不提供 `bash`/shell 命令工具，命令造成的其他改动也不跟踪。可启用的工具只有 `read`、`ls`、`write`、`edit`（[#760](https://github.com/sc117-labs/plinth/pull/760)、[#761](https://github.com/sc117-labs/plinth/pull/761)）。
- **写入和修改逐次确认并显示完整输入与差异。** 每次 `write`、`edit` 都弹出确认框，显示完整输入、改动前后差异和新建文件标记。工作目录内的改动可在本次对话内记住；目录外写入每次都问且不能记住。UNC 与设备路径写入/修改在探测前直接拒绝。这里只是确认闸，不是系统沙箱：Pi 和其他程序仍可读取其他文件、写文件和使用网络（[#761](https://github.com/sc117-labs/plinth/pull/761)）。
- **edit 精确匹配与非 UTF-8 拒绝。** `edit` 使用精确文本替换：每个 `oldText` 必须在原文件中唯一匹配且互不重叠，不做模糊匹配。不是合法 UTF-8 文本的文件（例如中文 GBK 文件）会在确认框出现前被拒绝，字节保持不变（[#761](https://github.com/sc117-labs/plinth/pull/761)）。
- **按回复撤销文件改动。** 每条通过 Pi 的 `write`/`edit` 改过文件的回复都提供“撤销本轮文件改动”：新建文件被删除，已有文件按写入前快照逐字节恢复；同一轮多次修改同一文件时恢复到最早原件。撤销只覆盖 Pi 的写和改工具，不撤销命令或其他程序的改动。文件不再等于写入后记录状态时撤销被拒绝并列出冲突文件；用同内容替换文件也可能因文件对象已变而拒绝撤销。若撤销过程中磁盘满或应用崩溃，文件可能只写入一部分，但原文仍在快照中（快照总量上限 64 MiB，达到上限会整条淘汰最旧回复并说明不能再撤销）。聊天库损坏或重建后，启动清理会删除已不存在对话的旧快照；导出对话不包含快照数据（[#761](https://github.com/sc117-labs/plinth/pull/761)）。
- **远程路径读取永不自动放行或记住。** 对 UNC/设备路径（包括解析到远程目标的链接）的 `read`、`ls` 每次都弹出确认框，且不提供记住授权；即使本次对话/工作目录已记住普通本地读取授权也不会自动放行。确认前不探测远程目标；普通目录外读取保持原有确认与记住行为（[#766](https://github.com/sc117-labs/plinth/pull/766)）。

**聊天工具与排队**

- **联网搜索工具。** 普通聊天增加工具菜单，可按对话开关 Brave Search API 或博查，并弹出显示完整查询与去向的确认框、工具卡片和可撤销的本次对话授权。MCP 暂未包含（[#741](https://github.com/sc117-labs/plinth/pull/741)、[#743](https://github.com/sc117-labs/plinth/pull/743)）。
- **生成中回车排队、Esc 停止。** 普通聊天在回答或总结生成中按回车会把文字和附件排队显示在输入框上方；正常结束后逐条发送，停止、失败或拒绝时退回输入框。Esc 与停止按钮一样停止生成，先让已打开的对话框/菜单处理，输入法组词时不触发。不包含对 Pi Agent 的插话（[#755](https://github.com/sc117-labs/plinth/pull/755)）。

**其他改动**

- Strata Control 接受 0.1.95+ 只有 VERSION、无 `BUNDLE.json` 的包（[#747](https://github.com/sc117-labs/plinth/pull/747)）；模型库迁移保留树内相对符号链接并拒绝逃出迁移树的链接（[#753](https://github.com/sc117-labs/plinth/pull/753)）；本地测试文档先构建 `fake_engine` 示例再跑引擎测试（[#752](https://github.com/sc117-labs/plinth/pull/752)）；`thiserror` 更新到 2.0.27（[#759](https://github.com/sc117-labs/plinth/pull/759)）。

**已知限制**

- 切换模型库后，旧实例列表的停止按钮仍可能操作新库中同名实例；停止前请核对当前模型库和实例（[#731](https://github.com/sc117-labs/plinth/issues/731)）。
- 经由未受管中间目录解析的链接在模型库迁移后仍可能悬空（[#754](https://github.com/sc117-labs/plinth/issues/754)）。
- Pi Agent 为测试版：仅本机模型，是确认闸而非系统沙箱，快照上限 64 MiB，撤销只覆盖 Pi 写/改工具，且不可执行命令。
- 未测：安装器安装后的打包窗口（运行安装器）；真实 SMB/UNC 共享或网络目标；Linux 真实 Pi 组件/模型运行；OneDrive 等云同步目录；macOS；arm64；Windows 安装器安装/覆盖升级及应用内更新；真实 GPU 推理；真实云端模型或真实第三方搜索服务；打包窗口中的原生文件夹选择。Linux 包未签名；Windows 安装包没有 Authenticode 签名。
