# Telegram 精简客户端候选

核查日期：2026-11-17。当前继续使用已接入桥接的 Kotatogram，本轮仅评估候选，不迁移账号、不安装候选客户端。

| 方案 | 项目资料 | 对本项目的判断 |
| --- | --- | --- |
| [Oxigram](https://github.com/Timon2306/oxigram) | Rust + Tauri / Svelte；作者声称窗口打开约 70 MB，托盘模式销毁 WebView 后约 5 MB；提供 Windows EXE / MSI | 优先研究的完整客户端候选。仓库 2026-11-14 创建，v0.1.0 同日发布，成熟度仍需验证。当前桥接不能直接复用；必须验证设备会话页截图、群/私聊读取、图片上传和回执关联。 |
| [Ferrogram](https://github.com/tikD1337/ferrogram) | Rust + Slint + TDLib；作者报告一次同账号闲置测量约 57.5 MB Private Bytes | 仓库 2026-11-16 创建，尚无 GitHub Release；README 的可用发送功能目前列出文本，设置、回复等尚未完成。暂不适合作为本项目替换客户端。 |
| [TDLib](https://github.com/tdlib/td) | 官方协议与数据库库，提供异步更新、聊天记录、发送等接口；可供 Rust 调用 JSON / C 接口 | 更适合未来做专用后台收发服务，不是可直接替换的桌面客户端。设备页截图仍需保留现有 GUI，或另行明确页面需求。需要新的登录/会话接入，不能把 tdata 当作 TDLib 数据直接复制。 |
| [64Gram](https://github.com/TDesktop-x64/tdesktop) | 基于 Telegram Desktop 的增强版本，仍在发布 Windows 版本 | 不是以裁剪功能和压低占用为目标的方案；目前没有本项目实测证据支持替换后更省内存。 |

## 如何理解占用数字

上述内存数字来自项目作者，尚未在本项目的虚拟机中测试。Oxigram 的代码按进程树汇总内存（含 WebView 子进程），Windows 新系统优先使用 Private Working Set；Ferrogram 表格使用 Private Bytes。两个指标不能直接用来比较谁更省，也不能把作者的数字保证为虚拟机中的结果。

资料：[Oxigram 内存统计代码](https://github.com/Timon2306/oxigram/blob/main/core/src/mem.rs)、[Ferrogram 测量方法与结果](https://github.com/tikD1337/ferrogram/blob/main/docs/BENCHMARKS.md)。

## 当前客户端可精简的方向

可以先测量登录同步完成后的空闲、收起窗口、打开设备页和发图过程，区分内存、CPU、GPU 与缓存占用。之后优先减少无用媒体下载、动画、聊天历史与图片缓存，保持设备页截图和桥接收发功能。

直接从构建中删除通话、直播、故事等模块，通常涉及大量交叉引用；缩小 EXE 不等于按同样比例降低常驻内存。更有潜力的方向是后台只维护必要聊天的收发，截图时才打开客户端窗口；需要额外开发和验证，未纳入本次自动回复 Release。

## 迁移前的验证门槛

- 同一账号、同一虚拟机，统计整个进程树，分别记录稳定空闲与发图峰值。
- 群历史完整读取，机器人回复与原始图片 message_id 正确关联。
- 私聊 UserID 解析、通知匹配、随机回复及重启/断网去重。
- 真实设备会话页可打开并截图，发送图片稳定，限流时遵守等待时间。
- 连续运行与断网恢复通过后，再决定是否替换现有客户端。
