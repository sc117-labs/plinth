# 浏览器扩展访问（仅一个精确来源）

Plinth 可以只允许**一个精确的浏览器扩展来源**，在本机使用两个推理接口：
`GET /v1/models` 与 `POST /v1/chat/completions`。默认拒绝。这个功能**不会打开
局域网访问**，也绝不会把管理接口 `/plinth/v1/...` 或 `/admin` 开放给扩展。

## 允许的范围

- 只允许一个精确来源，不支持通配符或列表：
  - Chrome / Edge：`chrome-extension://<32 个 a-p 小写字符>`（扩展 ID 可在
    `chrome://extensions` / `edge://extensions` 查到）。
  - Firefox：`moz-extension://<小写 UUID>`（在该扩展自己的页面里查看）。
- 只接受**本机回环**连接，并保留本地 `Host` 校验。
- 只允许不带查询串的 `GET /v1/models` 与 `POST /v1/chat/completions`。
- CORS 预检只允许这两个路径对应的 `GET`/`POST`，请求头只允许
  `authorization`、`content-type`、`x-api-key`。
- 真实请求必须带独立有效的推理访问密钥：`Authorization: Bearer <key>` 或
  `x-api-key: <key>`。管理密钥、`/admin` 会话、回环豁免、无密钥局域网模式或本机
  local-proof 都不能代替它。
- 只有通过了 Host、回环、精确单一 Origin、推理路由与方法校验的请求，才能读取安全的
  `401`、`403`、`429` 响应；这些响应带精确来源、`Vary: Origin` 与
  `Cache-Control: no-store`，正文为固定错误文案，不包含密钥或内部诊断。其他来源、
  重复 `Origin` 头和管理路径不会得到 CORS 许可。

## 桌面端：配置或替换（实时生效）

1. **不要**打开“允许局域网里的其他设备使用这台电脑上的模型”。
2. 打开 **设置 → 网络 → 浏览器扩展**，点圆形信息按钮查看范围与格式卡片
3. 在“扩展来源（精确）”中粘贴确切的扩展来源（如 `chrome-extension://…`），点“保存”
   运行中的桌面网关会从下一个请求起立即生效，无需重启
4. 如果还没有保存过访问密钥，在“推理访问密钥（只写）”里输入 16 到 128 个
   可打印 ASCII 字符（不能有空格），点“保存密钥”。输入框只写不回显；密钥沿用现有
   设置与凭据存储，正常 Windows 配置下不会写进 `settings.json`，也不会在界面或接口
   里显示。保存新密钥会立刻替换旧密钥。
5. 让扩展访问 `http://127.0.0.1:<端口>/v1`（默认端口 17870，`GET /v1/models`、
   `POST /v1/chat/completions`），请求带 `Authorization` 头里的密钥。管理接口与
   `/admin` 故意不对扩展开放。

## 桌面端：撤销（实时生效）

在 **设置 → 网络 → 浏览器扩展** 清空“扩展来源（精确）”并保存，或点“撤销”。旧来源
从下一个请求起立刻得到 `403`，无需重启。已保存的访问密钥会保留供以后使用，并且不会
回显；如需更换密钥，在同一卡片里保存一个新密钥即可。

桌面设置页是这项功能的唯一配置入口；`/admin` 不提供也不修改它。

## CLI：配置与撤销（需要重启进程）

`plinth run`、`plinth serve`、`plinth gateway`、`plinth models` 只在**启动时**读取
共享设置文件，没有热重载。因此修改扩展来源后必须**重启对应的 CLI 网关进程**；停止
该进程也会同时结束它的扩展访问。

1. 先停止需要修改的 CLI 网关进程。只为扩展使用时，**不要**传 `--access-key`、
   `--generate-key` 或局域网监听地址，这些参数会在该次运行中打开远程模式；监听地址
   保持默认回环。
2. 编辑 `%APPDATA%\Plinth\settings.json`（或显式 `--settings <文件>` 指定的文件），
   只设置下面两项，保持 `remote.enabled` 与 `lan.enabled` 关闭：

   ```json
   {
     "api": {
       "extension_origin": "chrome-extension://<32 个 a-p 小写字符>"
     },
     "remote": {
       "access_key": "<16-128 个可打印字符，不能有空格>"
     }
   }
   ```

   `remote.access_key` 是现有推理访问密钥字段。正常 Windows 配置下，应用加载时会把
   明文密钥迁移进 Windows 凭据管理器并从文件移除；测试或 `--settings` 临时配置只保留
   该显式文件。不要分享或提交这个文件。
3. 重新在回环地址启动 CLI 命令。只有选定扩展会拿到保存的推理访问密钥；普通本机请求
   仍然不需要密钥，`/admin` 与管理认证行为和以前完全一样（关闭 LAN 时，旧的远程密钥
   与回环豁免不会被带入本地语义）。
4. **撤销：** 停止该 CLI 进程，从同一设置文件删除 `api.extension_origin`（或设为
   `null`），再重新启动 CLI 命令。旧进程在重启前会继续使用已加载的旧来源；新进程从
   第一个请求起就拒绝旧来源。桌面端修改是实时的，不需要重启。

## 开发 / 测试说明（仅合成环境）

测试只使用临时设置文件和内存或临时回环监听，不接触真实 `%APPDATA%` 配置、凭据或
17870 端口。保存字段为 `api.extension_origin`；精确规则与用例见
`crates/plinth-engines/tests/extension_origin.rs` 与 `crates/plinth-cli/src/remote.rs`
的测试。
