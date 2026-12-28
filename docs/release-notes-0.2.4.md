# Plinth 0.2.4 — release notes

## English

### User-facing changes

**Model library and instances**

- **A native Basalt pack still starts from a saved instance when its file is in the content store.** Plinth keeps the registered `.basalt` library name when that name is a verified hard link to the same stored file. If the name is missing or has been replaced by a different file, the start is refused instead of guessing; no files are moved, copied or re-indexed ([#663](https://github.com/Scorp1o117/plinth/pull/663), for issue [#662](https://github.com/Scorp1o117/plinth/issues/662)).

**Documentation and dependencies**

- The bilingual BYOK chat guide keeps the released v0.2.3 boundary: an empty reply counts as a failed turn and is never resent automatically ([#664](https://github.com/Scorp1o117/plinth/pull/664)).
- Workspace dependency updates: tokio 1.55.0, libc 0.2.192 and zstd 0.14.6 ([#666](https://github.com/Scorp1o117/plinth/pull/666)).
- Installation tests synchronize final-move cancellation and competing target creation instead of relying on sleeps; product code is unchanged ([#667](https://github.com/Scorp1o117/plinth/pull/667)).

### Scope and known limits

- This release contains [#663](https://github.com/Scorp1o117/plinth/pull/663), [#664](https://github.com/Scorp1o117/plinth/pull/664), [#666](https://github.com/Scorp1o117/plinth/pull/666) and [#667](https://github.com/Scorp1o117/plinth/pull/667).
- The automated tests use made-up files and temporary folders. They do not convert or run real Basalt weights, and the reporter's hardware was not tested.

## 中文

### 用户变化

**模型库和实例**

- **原生 Basalt 包的文件进入内容存储后，仍可通过已保存的实例启动。** 当注册的 `.basalt` 库内文件名是同一个存储文件的经校验硬链接时，Plinth 保留这个名称。文件名缺失或已被替换为不同文件时，启动会被明确拒绝，不会猜测格式；不会移动、复制文件或重写索引（[#663](https://github.com/Scorp1o117/plinth/pull/663)，对应反馈 [#662](https://github.com/Scorp1o117/plinth/issues/662)）。

**文档和依赖**

- 中英文 BYOK 聊天指南沿用 v0.2.3 已发布的边界：空白回复算作失败的一轮，不会自动重发（[#664](https://github.com/Scorp1o117/plinth/pull/664)）。
- 工作区依赖更新：tokio 1.55.0、libc 0.2.192 和 zstd 0.14.6（[#666](https://github.com/Scorp1o117/plinth/pull/666)）。
- 安装测试改用同步机制安排最终移动取消和竞争目标创建，不再依赖固定等待；产品代码没有变化（[#667](https://github.com/Scorp1o117/plinth/pull/667)）。

### 范围与已知限制

- 本版包含 [#663](https://github.com/Scorp1o117/plinth/pull/663)、[#664](https://github.com/Scorp1o117/plinth/pull/664)、[#666](https://github.com/Scorp1o117/plinth/pull/666) 和 [#667](https://github.com/Scorp1o117/plinth/pull/667)。
- 自动测试使用合成文件和临时目录，没有转换或运行真实的 Basalt 权重，也没有在报告者的硬件上实测。
