# Linux / Oxigram 迁移实验（已停止）

2026-11-21 用户决定继续使用 Windows，并要求客户端登录时不必自行申请 Telegram API 凭据。
Oxigram 要求最终用户提供 api_id / api_hash，因此这条迁移路线不再推进。

以下代码仅保留为未发布实验：

- `oxigram/checkin/`：Slint 原生打卡界面，复用现有调度和校验逻辑。
- `src/engine.rs`、`src/runtime.rs`、`src/native_desktop.rs`、`src/oxigram_bridge.rs`：原生引擎接口与实验桥接。
- `oxigram/core/src/checkin.rs`、`oxigram/native/src/checkin_bridge.rs`：实验桥接。
- `scripts/linux/`：未经过 Linux 实机验证的依赖、Release 构建和桌面启动脚本。

开发机验证：原生引擎 23 项 Release 测试通过；Windows 目标的 Slint 打卡程序和定制 Oxigram 曾编译通过。
后续调整没有重新构建成品；没有 Linux 成品、Linux 实测、账号登录或真实打卡验收。
本目录不是可交付的 Linux 安装包，不应替换现用 Windows 打卡程序。

Windows 主程序入口为根目录 `Cargo.toml`，使用 GPUI 原生界面。本文所述 Linux / Slint 实验仍未恢复，`native-ui` 特性仅用于实验 crate 的 Oxigram 适配。
