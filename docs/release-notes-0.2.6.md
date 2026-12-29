# Plinth 0.2.6 — release notes

[Changes since 0.2.5 · 相对 0.2.5 的 7 项提交](https://github.com/sc117-labs/plinth/compare/d2cc29b8d465ce9fa4c2c464ac581e497200f08f...2a4ca1c65d9d667bc36e22e5469f2ccc41ead6db)

## English

**Chat previews**

- **SVG and Mermaid previews.** Finished replies with `svg` or `mermaid` code blocks get a Preview button. The block is drawn as a static image; scripts do not run and external resources do not load. The source and copy button stay available, and syntax errors or oversized diagrams show a short message ([#736](https://github.com/sc117-labs/plinth/pull/736), [#738](https://github.com/sc117-labs/plinth/pull/738)).
- **Static HTML preview.** `html` code blocks can be previewed as a static page inside a sandboxed frame. Scripts do not run and remote images and resources do not load; the source and copy button stay available, and oversized pages show a short message ([#738](https://github.com/sc117-labs/plinth/pull/738)).

**Conversation storage and tools backend**

- **Tool records and export versions.** Saved conversations keep tool calls and rounds; export chooses v1 or v2 JSON according to the content, and import accepts both. Conversations without tool calls keep the 0.2.5 format ([#739](https://github.com/sc117-labs/plinth/pull/739)).
- **Tool loop, reasoning passthrough and web-search backend.** The backend supports tool rounds, reasoning and opaque-field passthrough, and a Brave/Bocha search backend using a saved key. The tool backend is off by default; this release does not add a tools page or a web-search UI, so no search interface is offered ([#741](https://github.com/sc117-labs/plinth/pull/741)).

**Basalt compatibility**

- **Basalt 0.12 boundary.** Official Basalt 0.12 no longer includes `qwen35moe` and removes five control-vector flags. Plinth keeps compatible older or self-built Basalt builds for `qwen35moe`, explains why an official 0.12+ build is not used for it, and reports removed `--control-vector` flags instead of rewriting arguments; other models keep using the newest build. Old builds are preserved; a real GPU upgrade to Basalt 0.12 was not tested ([#740](https://github.com/sc117-labs/plinth/pull/740)).

**Chat fixes**

- **Context usage.** Context warnings and the context line use trusted counts and the last round of a multi-round tool reply, avoiding partial-count and summed-round false warnings; the figures under a reply still show totals over all rounds ([#744](https://github.com/sc117-labs/plinth/pull/744), [#745](https://github.com/sc117-labs/plinth/pull/745)).
- **Follow-ups.** An expanded diagnosis stays open across a language change; refused replies no longer leave an empty bubble and keep version switching; LAN summaries stop past 64 KiB or the length of the text being summarized; partial token counts are skipped for warnings and summary rates; multiple files read in parts keep fixed numbered labels; assistant cover cleanup and backup naming were fixed; the auto-load wording was corrected ([#744](https://github.com/sc117-labs/plinth/pull/744)).

**Known limits**

- After switching libraries, the old instance list's stop button can still act on a same-named instance in the new library; verify the current library and instance before stopping ([#731](https://github.com/sc117-labs/plinth/issues/731)).
- Basalt 0.12 was checked with simulated builds and update tests only; a real GPU upgrade was not tested.
- The tools/web-search backend is off by default and has no user interface in this release.
- The static previews were verified in the Edge/WebView2 engine with injected messages; they were not verified in a packaged Tauri window or on Linux WebKitGTK.

**Tested scope and untested items**

- On Linux, the candidate deb from workflow run 52496738188 (same tree as `c60903ce`, built before #745; labeled 0.1.11) was installed over 0.2.5 with `dpkg` manual overwrite. Ordinary conversations, conversations with attachments, and imported conversations opened and continued; deleting and undoing a conversation, and reinstalling 0.2.5 to read the data, passed.
- Not tested: overwriting the final release package, overwrite installs on Windows, in-app update, and single-message delete/edit/regenerate.

## 中文

**聊天预览**

- **SVG 和 Mermaid 预览。** 已完成的回复里，`svg` 或 `mermaid` 代码块会多一个“预览”按钮，转成静态图片显示；脚本不会运行，外部资源不会加载。源码和复制按钮始终保留，语法错误或图过大时给出简短提示（[#736](https://github.com/sc117-labs/plinth/pull/736)、[#738](https://github.com/sc117-labs/plinth/pull/738)）。
- **HTML 静态预览。** `html` 代码块可以在沙箱中作为静态页面预览；脚本不会运行，远程图片和资源不会加载；源码和复制按钮始终保留，页面过大时给出简短提示（[#738](https://github.com/sc117-labs/plinth/pull/738)）。

**对话存储与工具后端**

- **工具记录与导出格式。** 保存的对话会记录工具调用和轮次；导出按内容选择 v1 或 v2 JSON，导入同时接受两种格式。没有工具调用的对话保持 0.2.5 的格式（[#739](https://github.com/sc117-labs/plinth/pull/739)）。
- **工具循环、思考回传与联网搜索后端。** 后端支持工具轮次、思考与不透明字段回传，以及使用已保存密钥的 Brave/博查搜索后端。工具后端默认关闭；本版没有工具页面或搜索 UI，不提供搜索界面（[#741](https://github.com/sc117-labs/plinth/pull/741)）。

**Basalt 兼容**

- **Basalt 0.12 兼容边界。** 官方 Basalt 0.12 不再包含 `qwen35moe`，并移除了 5 个 control-vector 参数。Plinth 会为 `qwen35moe` 保留兼容的旧构建或自建构建，说明为什么不使用官方 0.12+ 构建，并在启动前指出已移除的 `--control-vector` 参数而不改写用户参数；其他模型继续使用最新构建。旧构建保留可用；实际 GPU 升级到 Basalt 0.12 未实测（[#740](https://github.com/sc117-labs/plinth/pull/740)）。

**聊天修复**

- **上下文用量。** 上下文提示和上下文栏优先采用可信计数，多轮工具回复采用最后一轮计数，避免部分计数和各轮合计造成的误报；回复下方的数字仍显示各轮合计（[#744](https://github.com/sc117-labs/plinth/pull/744)、[#745](https://github.com/sc117-labs/plinth/pull/745)）。
- **跟进修复。** 展开的诊断在切换语言后保持展开；被拒绝的回复不再显示空白气泡，并保留版本切换；局域网长总结超过 64 KiB 或原文长度时停止；警告和总结速率跳过部分 token 计数；多个文件分段读取时每个文件保持固定编号；助手封面清理和备份命名已修复；自动加载提示文案已修正（[#744](https://github.com/sc117-labs/plinth/pull/744)）。

**已知限制**

- 切换模型库后，旧实例列表里的停止按钮仍可能操作新库中的同名实例；停止前请核对当前模型库和实例（[#731](https://github.com/sc117-labs/plinth/issues/731)）。
- Basalt 0.12 只用模拟构建和更新测试核对，未做实际 GPU 升级测试。
- 工具/联网搜索后端默认关闭，本版没有界面入口。
- 静态预览在 Edge/WebView2 内核中用注入消息验证，尚未在打包后的 Tauri 窗口或 Linux WebKitGTK 上验证。

**测试范围与未测项**

- Linux 上，workflow run 52496738188 的候选 deb（与 `c60903ce` 同树，早于 #745，包标 0.1.11）用 `dpkg` 手动覆盖 0.2.5：普通对话、带附件的对话和导入的对话都能打开并继续聊天；对话删除、撤销删除以及装回 0.2.5 后读取数据均通过。
- 未测：最终包覆盖安装、Windows 覆盖安装、应用内更新、单消息删除/编辑/重新生成。
