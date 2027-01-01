# Plinth 0.2.9 — release notes

[Changes since 0.2.8 product · 相对 0.2.8 产品提交的 4 项变更](https://github.com/sc117-labs/plinth/compare/c90425aa288da92a04519e1bf1bfb24c39ffb1cd...9302cb1efc293a3c1967038eef46cdb827ad008a)

## English

**Live hardware support and engine v0.1.1**

- Live now supports NVIDIA Turing and newer cards through the multi-architecture v0.1.1 engine bundle (`sm_75`/`sm_80`/`sm_86`/`sm_89`/`sm_120`): Turing RTX 20 / GTX 16, Ampere/Ada and Blackwell RTX 50. Only `sm_89` is treated as hardware-tested; other supported cards download and start with a short “Not tested on this card” warning instead of being refused, including when the engine is missing (the download button remains available). Structural refusals remain: non-Windows x64, non-NVIDIA/no real GPU, and NVIDIA cards older than Turing (including Volta). The pinned on-demand engine asset is `plinth-live-engine-windows-x64-cuda13.4-sm75-sm80-sm86-sm89-sm120.zip`, 784,531,297 B, SHA-256 `bddcac68f7e77354354a5c263e219df8ded139e222ec21b6809c76c87ac70ada`; v0.1.0 remains unchanged and no engine/model weights are bundled in the app. PR evidence includes real sm_89 regression on RTX 4080 SUPER and a reported RTX 5080 laptop retest; Turing/Ampere and other cards are exercised with the untested warning rather than claimed as individually validated. [#821](https://github.com/sc117-labs/plinth/pull/821)

**Live preset voices**

- Adds a framed Voice control in Live settings with the built-in default kept as the default, plus eight presets (`qingling`, `xiyin`, `lively_girl`, `warm_female`, `cool_female`, `calm_male`, `bright_male`, `neutral`). One short bilingual line says changing the voice restarts the engine; the picker is available before a call and disabled during an active/detached call or deployment. Each preset's WAV and `prompt_cache.gguf` are pinned by size and SHA-256 at voice repository commit `8d4a2eaa653556685b32a76ae96f7a1c15e8220f` and downloaded on demand with progress/cancel/retry through the configured HF/ModelScope source order; the selected voice is fully SHA-256 verified before start and before a download is skipped. Starting with a preset stages a temporary overlay using hard links (never modifying the model or companions, and removed on failure/cancel/stop); changing voice then starting a new call restarts the engine with the new cache/reference, while renewal keeps the running voice. An unlinkable-drive error leaves the current call running. [#823](https://github.com/sc117-labs/plinth/pull/823)

**Manual engine-update recheck**

- Manual “Recheck” now recovers from a stale local primary rate-limit cooldown by performing at most one free `GET /rate_limit` probe for the official source key: sufficient anonymous/token quota clears only that primary cooldown and restores official verification; exhausted quota keeps/extends the cooldown; token 401 and secondary `Retry-After`/unknown legacy cooldowns remain respected. Rate-limit cache writes use cross-process locking and atomic replacement; official-source verification requirements are unchanged (no mirror-only trust bypass), and secondary limits now show their own retry wording in both languages. [#825](https://github.com/sc117-labs/plinth/pull/825)

**Tests only**

- Removes a Windows CI timeout race from the multi-folder lock serialization test by waiting on lock-release/contention signals instead of fixed sleeps; production lock timeout and data-protection behavior are unchanged. [#824](https://github.com/sc117-labs/plinth/pull/824)

**Tested vs not verified (this keyless phase)**

- PR/prior evidence: v0.1.1 asset was published and its size/digest verified by the release owner; PR #821 reports the real sm_89 regression and RTX 5080 laptop retest plus Live/UI suites; PR #823 reports synthetic voice tests, stand-in backend Edge proof and an anonymous voice-download/source-order test; PR #825 reports local mock-HTTP and temporary-directory update tests with old-code failures reproduced first; all PR CI checks pass and review threads are resolved.
- Not verified here / not claimed: real Turing, Ampere or other Blackwell hardware runs (those cards intentionally show the untested warning); real microphone/audio playback or GPU voice switching on this package; real network engine/voice download/cancel (not repeated; public v0.1.1 asset digest was checked from release metadata, downloads/cancels verified with isolated simulations/tests only); real GitHub API/proxy rate-limit behavior (local mock only); Linux real-window UI for the new voice/warning/notice; no credentials, microphones, real user profiles, training, in-use GPU or external test data were used. Final extracted-package keyless acceptance results are recorded in the release verification report.

## 中文

**Live 硬件支持与引擎 v0.1.1**

- Live 通过多架构 v0.1.1 引擎包（`sm_75`/`sm_80`/`sm_86`/`sm_89`/`sm_120`）支持 NVIDIA Turing 及更新显卡：Turing RTX 20 / GTX 16、Ampere/Ada 与 Blackwell RTX 50。仅 `sm_89` 被视为经过硬件测试；其他受支持显卡会显示简短“未在这张显卡上测试过”提示后允许下载和启动（不是拒绝），引擎未安装时也保留下载按钮。结构上不支持的情况仍拒绝：非 Windows x64、非 NVIDIA/无真实 GPU、早于 Turing 的 NVIDIA 显卡（含 Volta）。固定的按需引擎资产为 `plinth-live-engine-windows-x64-cuda13.4-sm75-sm80-sm86-sm89-sm120.zip`，784,531,297 B，SHA-256 `bddcac68f7e77354354a5c263e219df8ded139e222ec21b6809c76c87ac70ada`；v0.1.0 保持不变，应用不内置引擎或模型权重。PR 证据含 RTX 4080 SUPER 的真实 sm_89 回归及报告的 RTX 5080 笔记本复测；Turing/Ampere 和其他显卡以“未测试提示”处理，不宣称逐卡验证通过。 [#821](https://github.com/sc117-labs/plinth/pull/821)

**Live 预设音色**

- Live 设置新增带框音色控件：保留内置默认为默认，并提供 8 个预设（`qingling`、`xiyin`、`lively_girl`、`warm_female`、`cool_female`、`calm_male`、`bright_male`、`neutral`）。一行中英说明提示“更换音色会重启引擎”；通话前可选，通话中/离开通话挂起/部署时禁用。每个预设的 WAV 与 `prompt_cache.gguf` 按固定音色仓库提交 `8d4a2eaa653556685b32a76ae96f7a1c15e8220f` 以精确大小和 SHA-256 固定，并按已配置 HF/ModelScope 源顺序按需下载，带进度/取消/重试；启动前及跳过已有下载前均完整校验 SHA-256。选择预设启动时使用硬链接建立临时覆盖目录（不修改模型与伴随文件，失败/取消/停止时清理）；更换音色后开始新通话会以新缓存与参考音频重启引擎，续接保持运行中的音色；无法硬链接的磁盘会提示并保持当前通话继续运行。 [#823](https://github.com/sc117-labs/plinth/pull/823)

**手动检查引擎更新**

- 手动“重新检查”现在可恢复过期的本地主配额限流冷却：对官方源 key 最多执行一次免费的 `GET /rate_limit` 探测；额度充足时仅清除该主配额冷却并恢复官方校验，额度耗尽则保持/续期冷却；令牌 401 与二级 `Retry-After`/旧版未知冷却继续被遵守。限流缓存写入使用跨进程锁和原子替换；官方源校验策略不变（不会因本地缓存降级放行仅镜像安装），二级限流在界面显示独立“可重试时间”文案。 [#825](https://github.com/sc117-labs/plinth/pull/825)

**仅测试**

- 多文件夹锁串行化测试改用锁释放/竞争通知而非固定休眠，消除 Windows CI 偶发超时竞态；生产锁超时与数据保护行为不变。 [#824](https://github.com/sc117-labs/plinth/pull/824)

**已实测与未测（本轮无钥阶段）**

- PR/既有证据：v0.1.1 资产已由发布负责人发布并核对大小/摘要；#821 报告真实 sm_89 回归、RTX 5080 笔记本复测及 Live/UI 套件；#823 报告合成音色测试、替身后端 Edge 证明及匿名音色下载/源顺序测试；#825 以本地 mock HTTP 和临时目录测试并先复现旧代码失败；所有 PR CI 检查通过、审查线程已解决。
- 本轮未验证/不宣称：真实 Turing、Ampere 或其他 Blackwell 显卡运行（这些卡按设计显示未测试提示）；本包真实麦克风/音频播放或 GPU 音色切换；真实网络引擎/音色下载与取消（未重复；v0.1.1 资产摘要取自公开元数据，下载/取消仅由隔离模拟与测试覆盖）；真实 GitHub API/代理限流行为（仅本地 mock）；Linux 新控件真实窗口界面；未使用真实凭据、麦克风、用户配置、训练、占用中的 GPU 或外发测试数据。最终解包无钥验收结果记录在发布验证报告中。
