# Windows 客户端重新选型

用户要求：Windows、低占用、优先 Rust，最终用户登录时不必申请 api_id / api_hash。
本文包含源码、发行信息和本机离线构建验证；尚未替用户登录或验证服务器收图，未测量内存。

| 客户端 | 技术 | 用户自行申请 API | 核对结果 |
| --- | --- | --- | --- |
| Oxigram | Rust + Slint + grammers | 需要 | 不符合要求，停止接入 |
| Veygram | Rust + Slint + TDLib | 作者说明公开发行版内置项目凭据 | Windows x64 v0.1.0 安装包，早期开发；自编译仍需自己的凭据 |
| Quill | Rust + GPUI + TDLib | 自编译需要；本文未完成发行包登录验证 | 有 Windows 包，作者主要在 Mac 测试；不把 Mac 内存数据当 Windows 数据 |
| 64Gram | C++ + Qt，基于 Telegram Desktop | 普通发行包使用常规账号登录 | 有 Windows x64 v1.2.13 包；不是 Rust，也没有验证低内存优势 |

64Gram 可作为现有 Kotatogram 的替代候选，但发行包不含本项目自定义桥接，不能直接替换后沿用聊天读取和自动打卡。
Veygram 的作者报告了 57.5 MB Private Bytes，属于一次指定场景的作者测试，不能视为本机实测。

源码证据：

- https://github.com/Timon2306/oxigram/blob/main/core/src/config.rs
- https://github.com/tikD1337/veygram/blob/main/README.md
- https://github.com/tikD1337/veygram/blob/main/crates/app/src/config.rs
- https://github.com/tikD1337/veygram/releases/tag/v0.1.0
- https://github.com/shinycake/quill
- https://github.com/TDesktop-x64/tdesktop
- https://github.com/TDesktop-x64/tdesktop/releases/tag/v1.2.13

2026-11-21 查询及试用：已将作者 Veygram 安装包安装到工作区 build-tmp/veygram-trial/app，并使用独立 profile 启动。安装器也创建了开始菜单入口和卸载信息。未替用户登录、发送消息或修改现用账号凭据。

## Veygram 最新源码 Release 验证

- 未修改上游源码，提交 `44822638e8626a742e962f2e1cf31b1ee42d2bd6`（2026-11-20）。
- 作者 v0.1.0 发行包来自更早的 `306512b2fb17e52f66b2c045056dcf0f1ceefdb0`；最新源码已有附件按钮、原生文件选择、Ctrl+V 图片粘贴、发送预览、图片说明和作为文件发送。
- 发送链路：`crates/app/src/files.rs` 接入平台文件选择/剪贴板；`crates/ui/src/outgoing.rs` 生成 `Command::SendPhoto`；`crates/telegram/src/request.rs` 转换成 TDLib `sendMessage` / `inputMessagePhoto` / `inputFileLocal`。
- `cargo +nightly build --release -p tg-app --locked` 成功。使用现有 TDLib 发行 DLL 与配套运行库，编译目标为 Windows x64；Rust nightly 1.102 工具链。
- 执行 `cargo +nightly test --release --locked -p tg-telegram -p tg-ui --lib`；详细结果保存在 `build-tmp/veygram-source-release-tests.log`。
- 编译产物自带的 `--demo --snapshot ... --check ...` 启动退出码 0，返回 ready=true、5 个模拟聊天、50 条消息、error 空。实际截图已确认输入框左侧有回形针。此演示不连接 TDLib、不上传文件。
- 自编译包没有作者 API 凭据，正常登录仍要求 `TG_API_ID` / `TG_API_HASH` 或 `.env`。源码演示无需凭据；未提取作者发行包中的凭据，也未复用登录资料。
- 包：`dist/veygram-20261121-source-release.zip`，包含 EXE、所需 DLL、许可证、对应源码、demo.cmd、使用独立 profile 的 start.cmd 与说明。
- 仅确认发图实现已经编进新包，真实上传与服务器送达尚未验证。此包未接入 telegram-checkin 自动打卡桥接。
