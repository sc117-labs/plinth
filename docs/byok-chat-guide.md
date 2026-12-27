# Chatting with a cloud service in Plinth / 在 Plinth 中用云端服务聊天

[English](#english) · [中文](#中文)

---

## English

> This describes the version of Plinth that has a model button at the top of the chat. Older versions have a separate page that sends one message at a time; there, follow the text in the app. Never put a key in a message, a screenshot or a log: it belongs only in the key field.

### What it does

You can use the API of a provider in the same chat as the models on your PC. It works with services that speak the OpenAI API (`/chat/completions`). It is for Plinth on Windows; Plinth on Linux has no safe place for the key yet.

Requests to the service use your account there and **may cost money**.

### Set it up

1. In the chat, press the name of the model at the top, then **Add a cloud service**. The same form is in **Settings → Network and downloads**.
2. Fill in:
   - **Service base URL**: the API base your provider gives, for example `https://api.example.com/v1`, not the full `.../chat/completions` address. No user name, password, `?` or `#`.
   - **Model ID**: the complete name your provider gives.
   - **API key**.
3. Save. Saving sends nothing to the service. The three are kept together in Windows Credential Manager, and the key is never shown again.

A service that you add from a conversation is used by that conversation at once.

**Saving the service again**, even with nothing but another model, makes it a new one. If you opened the form from a conversation that was with the service, that conversation goes on with the new one at once. Every other conversation that used the old one asks once, with **Go on with** the host, before it sends anything. A reply that is on its way meanwhile still comes in full from the service it was asked from.

### Use it

- Press the name of the model at the top and choose the service. You can type another model's name, or press **Get the model list**. The list is asked for only when you press that.
- Choosing sends nothing, and keeps what you have written and attached.
- While a conversation goes to the service, a line above the message field says so: **Cloud · the host · what it gets**. With an `http://` address it also says **not encrypted**: anybody between you and the service can read such a request, and the key.
- **The service gets the whole conversation each time you send**, with the files of its messages. When there are files the line says how many; press it to see their names. Earlier messages for which there is a summary are replaced by the summary.
- **Summarize earlier messages and continue** sends those messages to the same service, which writes the summary.
- New conversations begin with the kind you chose last, on this PC or in the cloud.
- Conversations are saved on this PC like all others.

You can go back to a model on your PC at any time, in the same conversation.

### When something does not work

| What you see | What to do |
| --- | --- |
| The service was saved again since this conversation used it | Press **Go on with** the host. Plinth does not send an older conversation to a changed service by itself. |
| The service was removed | Add it again, or choose a model on your PC. |
| The service did not accept the key | Check the key at the provider, then enter it again under **Change the service**. |
| The balance or quota is used up | Top up at the provider. |
| The model or address was not found | Check both. Some services need `/v1` in the address. |
| Too many requests | Wait a little and try again. |
| The conversation is longer than the model can read | Begin a new conversation from an earlier message, leave out large files, or choose a model with a longer context. |

What the service said is shown with most errors. If it repeats your key, Plinth takes the key out. That is done only with errors: a normal answer is shown and saved just as it came. Plinth sends nothing twice by itself. **Stop** ends the reply on your PC, but the service may already have done, and charged for, the work.

Plinth uses the proxy from Settings, or that of Windows. Addresses in your own network are reached directly. Plinth does not follow a redirect, so that the key never goes to another host.

### Remove it

Open the form again and press **Remove**. The service and its key are deleted from this PC. Your conversations stay.

---

## 中文

> 这里说的是聊天页顶部有模型按钮的版本。更早的版本是单独一页、一次只发一条消息，请按应用里的说明操作。不要把密钥写进消息、截图或日志，它只该填进密钥输入框。

### 它能做什么

在同一个聊天里，除了本机模型，还可以用服务商的 API。支持 OpenAI 兼容的服务（`/chat/completions`）。目前只有 Windows 版能用；Linux 版还没有可以安全保存密钥的地方。

发给服务的请求用的是你在那边的账号，**可能产生费用**。

### 设置

1. 在聊天页点顶部的模型名，再点**添加云端服务**。**设置 → 网络与下载**里是同一个表单。
2. 填写：
   - **服务地址**：服务商给的 API 基址，例如 `https://api.example.com/v1`，不是完整的 `.../chat/completions`。不要带用户名、密码、`?` 或 `#`。
   - **模型 ID**：服务商给的完整名称。
   - **API 密钥**。
3. 保存。保存时不会向服务发送任何内容。三项一起存进 Windows 凭据管理器，密钥之后不会再显示。

从某个对话里添加的服务，那个对话会马上用上。

**重新保存服务**后，哪怕只改了模型，也算一个新的服务。如果是从正在用云端服务的对话里打开表单的，那个对话会马上用上新的；其他用过旧服务的对话，要先点一次**继续用**那个主机名，才会再发送。这期间已经发出的消息，仍由发出时的那个服务答完。

### 使用

- 点顶部的模型名，选择云端服务。可以直接输入别的模型名，也可以点**获取模型列表**；只有点了才会向服务请求列表。
- 选择本身不发送任何内容，已经写的文字和附件都留着。
- 对话使用云端服务时，输入框上方一直有一行提示：**云端 · 主机名 · 会发送什么**。地址是 `http://` 时还会写**未加密**：中间经过的人能看到请求内容和密钥。
- **每次发送，服务都会收到整个对话**，包括消息里的附件。有附件时，这一行会写明几个文件，点开能看到文件名。已经总结过的较早消息，会用总结代替。
- 点**总结旧消息并继续**时，这些旧消息也会发给同一个服务，由它写总结。
- 新对话跟着你最近一次选的种类：本机或云端。
- 对话和其他对话一样保存在这台电脑上。

在同一个对话里，随时可以换回本机模型。

### 遇到问题时

| 看到的提示 | 怎么办 |
| --- | --- |
| 这个对话用过之后，云端服务重新保存过 | 点**继续用**那个主机名。Plinth 不会自己把旧对话发给改过的服务。 |
| 云端服务已经删除 | 重新添加，或选一个本机模型。 |
| 服务不接受这个密钥 | 到服务商那里检查密钥，再点**修改云端服务**重新填写。 |
| 余额或额度不足 | 到服务商那里充值。 |
| 找不到这个模型或地址 | 检查两者。有些服务的地址需要带 `/v1`。 |
| 请求太频繁 | 稍等一会儿再试。 |
| 对话超过了模型能读的长度 | 从较早的消息分出新对话、去掉大附件，或换一个上下文更长的模型。 |

多数报错会附上服务商的原话；如果里面带有你的密钥，Plinth 会把密钥去掉。只有报错会这样处理，正常的回答照原样显示和保存。Plinth 不会自动重发。点**停止**只是让本机停下，服务那边可能已经处理并计费。

Plinth 使用设置里的代理，没有填就用 Windows 的。内网地址直接连接。Plinth 不跟随跳转，密钥不会被带到别的主机。

### 移除

再次打开表单，点**移除**。服务和密钥会从这台电脑删除，对话都保留。
