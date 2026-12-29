# Plinth 0.2.5 — release notes

[Changes since 0.2.4 · 相对 0.2.4 的 28 项提交](https://github.com/sc117-labs/plinth/compare/1750d55f461f3a1b9746cfd665f58683eae6a559...d2cc29b8d465ce9fa4c2c464ac581e497200f08f)

## English

**Chat, rebuilt**

- **Conversations are kept.** They are saved on this PC and are there after a restart. You can search titles and messages, rename, pin, and delete with undo. A temporary conversation is never saved ([#701](https://github.com/sc117-labs/plinth/pull/701), [#706](https://github.com/sc117-labs/plinth/pull/706)).
- **Replies are easier to read.** Markdown, tables, formulas and highlighted code, with copy buttons ([#700](https://github.com/sc117-labs/plinth/pull/700)).
- **Try again without losing anything.** Regenerate a reply, edit a question and send it again, continue a reply that was cut off, or start a new conversation from any reply. Older versions stay, and you can switch between them ([#707](https://github.com/sc117-labs/plinth/pull/707)).
- **Export and import.** Markdown for reading, JSON to bring a conversation back ([#707](https://github.com/sc117-labs/plinth/pull/707)).
- **Choose the model in the chat.** Click its name at the top to use the running model, start another one on this PC, or use your own cloud service. The same conversation can move between them ([#703](https://github.com/sc117-labs/plinth/pull/703), [#710](https://github.com/sc117-labs/plinth/pull/710)).
- **Your own cloud service (BYOK) is now an ordinary chat.** It keeps several rounds, streams its reply, and no longer asks for confirmation each time. A line above the message box says when a conversation is sent to the cloud, and to which host. A saved service still works; you don't enter the key again ([#703](https://github.com/sc117-labs/plinth/pull/703), [#708](https://github.com/sc117-labs/plinth/pull/708), [#710](https://github.com/sc117-labs/plinth/pull/710)).
- **Summarize long documents in parts.** If a file does not fit in the context window, Plinth can send it to the selected model in parts, each with your question, then combine the notes into one answer. You can see the estimated number of parts before starting, follow progress and stop at any time. Treat summaries from small models as a rough guide and check figures against the original. ([#730](https://github.com/sc117-labs/plinth/pull/730), [#734](https://github.com/sc117-labs/plinth/pull/734))
- **Read PDFs in chat.** Attach or drop a PDF to extract text page by page. You can cancel, select pages or find passages by question. For scanned pages, choose to send images to a vision model. An image-only PDF waits for your choice before sending ([#729](https://github.com/sc117-labs/plinth/pull/729)).
- **Read Word, Excel and PowerPoint files.** Attach .docx, .doc, .xlsx, .xls or .pptx files. Plinth extracts the text on your computer. When you first attach a document, Plinth sends the full text by default if it fits or if the cloud service does not report its context size. Otherwise, choose sheets, slides or passages yourself, or let Plinth find passages that match your question. Long text files work the same way ([#728](https://github.com/sc117-labs/plinth/pull/728)).
- **Text files are no longer cut off at 256 KB.** When you continue a cloud conversation or regenerate a reply, the cloud service receives the text included in the history for that request. This includes the entire file if you sent it in full. A message is no longer limited to 8 files. Earlier messages with text files can now be summarized ([#727](https://github.com/sc117-labs/plinth/pull/727)).
- **Summaries have no fixed length limit.** Their length follows the conversation and the model's context, also on the chat page for your local network. A summary that isn't complete is never saved ([#704](https://github.com/sc117-labs/plinth/pull/704), [#713](https://github.com/sc117-labs/plinth/pull/713)).
- Clearer messages when a model returns nothing or won't start, and file windows stay in front of Plinth ([#714](https://github.com/sc117-labs/plinth/pull/714)).
- The figures under every reply are still there: first token, total, input speed, output speed and generated tokens.

- Starting a local model from a cloud conversation switches the conversation to that model. If the destination changes while a send is waiting, the draft stays put until you send again ([#711](https://github.com/sc117-labs/plinth/pull/711)).
- When a cloud service reports that a reply is complete but keeps the connection open, Plinth waits up to five seconds for usage figures before finishing ([#712](https://github.com/sc117-labs/plinth/pull/712)).

- **Assistants** save a system prompt, parameters and a default model. Start a chat with one click, change its cover, set it as the default, duplicate it or undo a deletion. Editing an assistant leaves existing chats unchanged.
- **Chat options** let you set the system prompt, temperature, `top_p`, `top_k`, `min_p`, maximum reply length and thinking for each conversation. Leave a field blank to use the engine or service default. Local engine errors show the original explanation.
- **Quick phrases** insert frequently used text when you type `/`. You decide when to send it.
- **Context usage** uses counts reported by the engine when available and estimates the rest. This reduces premature warnings for Chinese text.

**Other changes**

- **KVMem on Windows x64.** Manually import an unpacked package to use KVMem with separate builds and run folders from PolyStrata. Plinth does not download it automatically. Launching a real package from another working directory and checking its process environment remain untested ([#732](https://github.com/sc117-labs/plinth/issues/732)).
- Only the latest refresh updates the instance list. After switching libraries, verify the current library and instance before stopping it. Two cases involving stale controls remain open ([#731](https://github.com/sc117-labs/plinth/issues/731)).
- Plinth leaves temperature, `top_p`, `top_k`, presence penalty, reasoning effort and thinking budget to NInfer and the model when you leave them blank. On supported builds, a blank maximum output uses the context length set at startup. Input also occupies context, so the actual reply may be shorter. These defaults have not been tested with a real NInfer model ([#723](https://github.com/sc117-labs/plinth/pull/723)).

- The download page supports release links from both repository addresses after the move ([#684](https://github.com/sc117-labs/plinth/pull/684)).
- Two intermittent engine test failures were fixed ([#705](https://github.com/sc117-labs/plinth/pull/705)). The demo backend builds again and Windows CI checks it ([#709](https://github.com/sc117-labs/plinth/pull/709)).

**Known limits**

- If two attachments have the same name and byte count, the model may confuse them. Give them distinct names before attaching them ([#735](https://github.com/sc117-labs/plinth/issues/735)).
- A cloud service can be used on Windows only for now; Linux can't store its key yet.
- Versions up to 0.2.4 did not save conversations, so there are none to bring over.
- Very small models write poor summaries: they may leave out facts or repeat themselves. You can stop at any time.
- Context estimates may still be inaccurate when a service reports partial counts. We tested chat options and assistants with llama.cpp and two small models. Summaries displayed and saved correctly, though we could not verify every request from the logs.
- Tested in the packaged Windows app with small models on the CPU and a simulated cloud service. Scanned PDF pages were tested with a vision model on Windows. We did not test other engines, GPU inference, live cloud services, or out-of-memory conditions. On Ubuntu 24.04, a build from the same source tree passed fresh deb and AppImage launches and an upgrade from the 0.2.4 deb. Its version number differed from the release package. Selecting individual slides was tested only in the UI. We did not test switching between versions with saved attachments.

## 中文

**聊天页全面重做**

- **对话会保存下来。** 对话存在这台电脑上，重启后还在。可以搜索标题和内容、改名、置顶，删除后能撤销。临时对话不会保存（[#701](https://github.com/sc117-labs/plinth/pull/701)、[#706](https://github.com/sc117-labs/plinth/pull/706)）。
- **回答更好读。** 支持 Markdown、表格、公式和代码高亮，可以一键复制（[#700](https://github.com/sc117-labs/plinth/pull/700)）。
- **可以反复试，旧内容不会丢。** 重新生成回答、改了问题再发、把没写完的回答继续写下去，或从任意一条回答开一个新对话。旧版本都留着，可以来回切换（[#707](https://github.com/sc117-labs/plinth/pull/707)）。
- **导出和导入。** Markdown 用来阅读，JSON 可以再导回来（[#707](https://github.com/sc117-labs/plinth/pull/707)）。
- **在聊天里直接换模型。** 点顶部的模型名，就能用正在运行的模型、启动这台电脑上的另一个，或使用自己的云端服务。同一个对话可以在它们之间切换（[#703](https://github.com/sc117-labs/plinth/pull/703)、[#710](https://github.com/sc117-labs/plinth/pull/710)）。
- **自带密钥（BYOK）的云端服务变成普通聊天。** 可以连续多轮，回答边生成边显示，不再每次弹窗确认。对话会发到云端时，输入框上方会写明发给哪个地址。已保存的服务照常可用，不用重新填密钥（[#703](https://github.com/sc117-labs/plinth/pull/703)、[#708](https://github.com/sc117-labs/plinth/pull/708)、[#710](https://github.com/sc117-labs/plinth/pull/710)）。
- **总结不再有固定的长度上限。** 写多长由对话内容和模型的上下文决定，局域网聊天页也一样。没写完的总结不会保存（[#704](https://github.com/sc117-labs/plinth/pull/704)、[#713](https://github.com/sc117-labs/plinth/pull/713)）。
- 模型没有返回内容或启动失败时，提示更清楚；选择文件的窗口会保持在 Plinth 前面（[#714](https://github.com/sc117-labs/plinth/pull/714)）。
- 每条回答下面的数据照常显示：首字延迟、累计、输入速度、输出速度和生成量。

- 从云端对话中启动本机模型后，对话会切到该模型。如果等待发送时目标发生变化，草稿会保留，等你再次点击发送（[#711](https://github.com/sc117-labs/plinth/pull/711)）。
- 云端已报告回答结束却一直保持连接时，Plinth 最多再等 5 秒接收用量统计，然后结束生成（[#712](https://github.com/sc117-labs/plinth/pull/712)）。

- **助手**可以保存系统提示词、参数和默认模型，一键开启新对话。支持换封面、设为默认、复制和撤销删除。修改助手不会改变已有对话。
- **对话选项**支持为每个对话设置系统提示词、温度、`top_p`、`top_k`、`min_p`、最长回答和思考开关。留空的参数由引擎或服务决定。本机引擎拒绝请求时会显示原始原因。
- **快捷提示词**支持在输入框输入 `/` 插入常用语，插入后不会自动发送。
- **长文档可以分段总结。** 文件超出上下文窗口时，可以让 Plinth 把文件分段发给所选模型，每段都带上你的问题，最后汇总成一条回答。开始前能看到预计段数，读取时能查看进度，随时可以停止。小模型的总结只能当作大致参考，重要数字请核对原文（[#730](https://github.com/sc117-labs/plinth/pull/730)、[#734](https://github.com/sc117-labs/plinth/pull/734)）。
- **聊天里能读 PDF。** 选择或拖入文件后逐页提取文字，随时可以取消，也能选页或按问题找段落。扫描页可选择作为图片发给看图模型。整份都是扫描页时，选好前不会发送（[#729](https://github.com/sc117-labs/plinth/pull/729)）。
- **能读 Word、Excel 和 PPT。** 直接附加 .docx、.doc、.xlsx、.xls、.pptx 等文件，Plinth 会在本机解析。首次添加时，如果上下文放得下，或云端服务的上下文大小未知，默认把全文发给模型。放不下时，可以自己选工作表、幻灯片或段落，也可以让 Plinth 按问题找出相关段落。很长的文本文件也一样（[#728](https://github.com/sc117-labs/plinth/pull/728)）。
- **文本文件不再只发前 256 KB。** 用云端模型续聊或重新生成时，云端服务也会收到本次请求包含的历史附件内容。此前整份发送的文本会随这些消息再次整份发送。一条消息不再限 8 个文件，带文本文件的旧消息也能总结（[#727](https://github.com/sc117-labs/plinth/pull/727)）。
- **上下文用量**优先采用引擎返回的实际数字，只估算缺少的部分，减少中文对话过早出现的容量提醒。

**其他改动**

- **Windows x64 可手动导入已解压的 KVMem 包。** KVMem 与 PolyStrata 分开管理构建和运行目录，Plinth 不会自动下载。真实包跨工作目录启动和进程环境隔离尚未实测（[#732](https://github.com/sc117-labs/plinth/issues/732)）。
- 实例列表只采用最近一次刷新的结果。切换模型库后，停止实例前请核对当前库和实例。仍有两种情况可能误停另一库的同名实例（[#731](https://github.com/sc117-labs/plinth/issues/731)）。
- 温度、`top_p`、`top_k`、存在惩罚、推理强度和思考预算留空时，Plinth 不传相应参数，由 NInfer 和模型决定。如果构建支持最大输出选项且该项留空，Plinth 传入启动时的上下文长度，输入也会占用上下文，实际回答可能更短。以上默认行为尚未用真实模型在 NInfer 上验证（[#723](https://github.com/sc117-labs/plinth/pull/723)）。

- 官网下载页兼容仓库迁移前后的发布链接（[#684](https://github.com/sc117-labs/plinth/pull/684)）。
- 修复两项引擎测试偶发误报（[#705](https://github.com/sc117-labs/plinth/pull/705)）。演示后端恢复编译，Windows CI 增加对应检查（[#709](https://github.com/sc117-labs/plinth/pull/709)）。

**已知限制**

- 如果两个附件同名且字节数相同，模型可能混淆来源。建议先改成不同的文件名再添加（[#735](https://github.com/sc117-labs/plinth/issues/735)）。
- 云端服务目前只能在 Windows 上使用，Linux 版还不能保存密钥。
- 0.2.4 及更早的版本不保存对话，所以没有旧对话可以带过来。
- 很小的模型总结写得不好，可能漏掉内容或一直重复，可以随时停止。
- 服务只返回部分计数时，上下文估算仍可能不准。助手和对话选项已用 llama.cpp 和两个小模型验证。总结显示和保存正常，部分请求未能通过日志核实。
- 已在 Windows 打包版里用 CPU 运行的小模型和模拟的云端服务测试。Windows 上已用看图模型测试 PDF 扫描页。未测试其他引擎、显卡推理、真实云端服务或内存不足的情况。Ubuntu 24.04 上，同一源码树的测试包通过 deb 和 AppImage 全新启动及从 0.2.4 deb 覆盖安装，测试包版本号与正式包不同。仅做了部分幻灯片选择的界面测试，未实测带已保存附件的对话在新旧版本之间来回切换。
