# 64Gram 自编译桥接版

本次目标是包含本项目桥接的 Windows x64 Release 客户端。上游普通发行包不包含这些接口，不能直接替代本项目原有 Kotatogram 桥接。

## 源码与构建

- 基础源码：`TDesktop-x64/tdesktop`，标签 `v1.2.13`，提交 `0cf2411c664d14e67a2b8efbb092969162552aaf`。
- 配置使用上游 `.github/workflows/win.yml` 标注的 open credentials；不从其他客户端二进制提取凭据，也不要求最终用户输入 API ID/hash。实际账号登录仍由用户完成。
- Qt 6.11.2、FFmpeg 8.1.3，依赖补丁版本与上游 prepare 脚本一致。
- Visual Studio 18 / MSVC v145，Windows x64，Release；关闭 C++ LTO、自动更新及崩溃上传。自动更新关闭是为了避免上游更新覆盖本地桥接。
- 保留旧 Kotatogram 源码和库；新增 Qt、FFmpeg 和构建目录独立存放。

构建入口：`build-tmp/build-64gram.py`。依赖构建入口：`build-tmp/build-64gram-qt.py`、`build-tmp/build-64gram-ffmpeg.py`；它们复用本机 `release-deps.py` 的 MSVC 环境，因此不是通用安装脚本。

## 桥接

新增 `Telegram/SourceFiles/integration/checkin_bridge.*`，随已登录会话启动和结束；只监听 `127.0.0.1`，使用随机令牌验证调用。

为兼容现有打卡程序，发现文件和协议仍沿用 `kotatogram-bridge-<pid>.json`、protocol 3 和原 engine 字段，额外通过 `client=64gram` 标记客户端。文件不应分发给他人。

支持读取聊天、解析目标、发送图片/文字、读取真实设备会话、打开设备页面和私聊回复。`list_targets` 同时返回已加载的私聊、群组、频道和 `folders` 列表；聊天附带 `folder_ids`，按 Telegram 自身的文件夹筛选规则判断归属。GPUI 可按文件夹选择打卡群或查岗机器人，自动保存目标 ID；若聊天尚未加载，先在客户端打开对应文件夹并刷新。文件夹列表尚未就绪时返回“正在加载，请稍后刷新”。图片通过原生上传管线发送，固定 random_id 用于重试去重；完成回调在服务器确认发送后触发。打卡程序仍需读回本人图片，并匹配机器人对该图片的回复，才能确认打卡成功。

配套 `telegram-checkin.exe` 增加对 `64Gram.exe` 的进程和截图识别。启动时不要同时保留两个已登录的桥接客户端，以免自动发现选中其他账号。

网页调试版还提供 `webview_open`、`webview_list` 和 `webview_eval`，用于通过机器人底部菜单打开小程序、列出当前账号已打开的窗口，并在指定主页面执行异步 JavaScript、返回 JSON 结果或错误。等待打开的流程通过会话内的定时回调执行，保留 Telegram 原有的首次打开确认，并按机器人 ID 和菜单来源绑定窗口。脚本编辑、示例和本地保存由打卡程序提供。使用及协议见 [小程序网页调试](webview-debug.md)。

## 替换方式

1. 关闭打卡程序和原 Kotatogram；保留旧文件以便回退。
2. 把桥接版 `64Gram.exe` 和配套 `telegram-checkin.exe` 放入新目录；不要用上游普通 `64Gram.exe` 覆盖它。
3. 先启动 64Gram，由用户登录；不覆盖或自动迁移原客户端的 `tdata`。
4. 启动配套打卡程序，先执行健康检查和只读聊天读取，核对账号、目标群和设备截图，再使用自动任务。
5. 原打卡配置位于 `%LOCALAPPDATA%/telegram-checkin/data`，更换程序目录不会清空配置。

## 设备页截图修复版

- 默认设备名称恢复为电脑主机名，与旧 Kotatogram 的行为一致；用户在“重命名”中设置的名称仍优先使用。不会修改其他设备的型号和地理位置。
- 打开设备页时先恢复主窗口，再按 480×800 的 Qt 逻辑尺寸缩小并贴齐当前显示器工作区右下角。配套打卡程序也按 Windows DPI 换算尺寸。
- 桥接返回实际可见设备面板在客户端内的物理像素坐标；随机截图偏移不会越过设备面板，画面仍延伸到屏幕右下角以保留任务栏时间。
- 校验实际设备面板，保留黑屏、文本边缘、页面颜色和前后状态检查，取消对绿色 Android 设备图标的要求。面板不完整或截图期间位置变化时会重试。
- `capture-fix` 包需要同时替换两个 EXE，并保留 `modules` 文件夹和原有登录数据。

## 当前验证

- 配套打卡程序截图修复回归测试 28 项通过，包含无 Android 会话的设备面板、黑屏拒绝和面板边界保护。
- Qt 6.11.2 静态 Release 编译、安装成功；FFmpeg 8.1.3 静态 Release 编译成功。
- 64Gram 主程序 Release 编译与链接成功，包含桥接；使用独立空 profile 启动 10 秒保持运行，再通过同一 profile 的 `-quit` 正常退出，两个退出码均为 0。
- 两个 EXE 均为 x64，未直接依赖 VCRUNTIME/MSVCP/MSVCR/CONCRT 运行库 DLL；保留构建输出的 ANGLE 模块。包内 EXE、来源和 SHA256 已核对，ZIP 完整性通过。
- 尚未替用户登录或发送真实 Telegram 消息，也没有本机内存占用对比数据。
