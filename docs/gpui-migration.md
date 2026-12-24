# GPUI 界面迁移记录

Windows 主程序已改为 GPUI 0.3.0，直接使用 `gpui_platform_windows` 和 Direct3D 后端。Cargo 入口位于项目根目录。

## 实现

- `src/ui.rs`：打卡任务、私聊查岗、工具诊断、运行日志、聊天选择、图片预览、托盘操作。
- `src/text_input.rs`：中文输入法接口、UTF-16 选择范围、复制粘贴、键盘选择、Tab 导航和长文本水平滚动；Ctrl+S 保存配置。
- `src/engine.rs`、`src/runtime.rs`：独立引擎接口、后台任务、类型化事件和原生窗口操作。
- 打卡调度、跟随、发送去重、失败重试与回执校验仍由原有引擎负责。
- 查岗支持 `@chagang001_bot`：只提取真实提醒中的唯一【关键词】，首次识别后随机等待 0～120 秒，保留计划时间及发送编号，手动回复去重，读取“已记录”回执区分按时与超时。
- 新版 64Gram 桥接列出 Telegram 文件夹、聊天所属文件夹及私聊机器人，GPUI 可从“打卡”“查岗”等文件夹选择聊天并保存目标，无需手填 ID。
- 继续读取 `%LOCALAPPDATA%\telegram-checkin\data`；历史项目数据迁到 `legacy-data/`，53 个文件逐项 SHA256 校验一致。

已清理旧应用框架依赖、入口目录、前端资源、生成的权限与 schema、测试缓存、旧测试 crate、过期打包脚本和旧版打卡程序发行包。现有客户端登录资料保留。

## 验证

- `cargo check --all-targets --locked`：通过。
- `cargo test --release --all-targets --locked --target x86_64-pc-windows-msvc`：43 项通过。
- `build-release.ps1`：Release 构建并复制到 `bin/` 成功。
- `scripts/test-gpui-ui.py`：独立数据目录实际启动窗口，验证中文和表情输入后保存、四个页面渲染、离线关闭退出、关闭到托盘、恢复窗口，以及通过本地模拟桥接从“查岗”文件夹选中机器人并保存，6 项通过。模拟桥接只接受聊天列表查询。
- 配套 64Gram 已重新编译并链接；使用独立空 profile 启动 10 秒并正常退出，通过。
- Windows 构建依赖树、锁文件及应用源码检查通过；界面不依赖浏览器运行时。

窗口验证在离线或截图诊断模式完成，未发送真实 Telegram 消息。关键词识别与回执使用用户提供的真实消息样本验证；随机等待、重启保持计划和去重由离线测试覆盖。文件夹选择使用本地模拟数据验证，真实账号文件夹读取仍需在配套客户端登录后核对。

发行包 `dist/telegram-checkin-gpui-x64.zip` 含 GPUI 程序、新版 64Gram 桥接客户端、模块、相关源码和许可证。旧配置与客户端登录资料保留；旧版 Kotatogram 桥接不提供新增的文件夹列表。
