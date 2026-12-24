# 小程序网页调试

Windows 配套桥接版 64Gram 在原有本机协议 3 上提供 `webview_open`、`webview_list` 和 `webview_eval`。仍通过现有 `127.0.0.1` WebSocket 和随机令牌认证，不另开调试端口。

## 界面

1. 启动配套 64Gram，在打卡程序“网页调试”页填写 OA 机器人（默认 `@hub_oa_prod_bot`），点击“打开 OA”。
2. 客户端按底部菜单原生路径打开网页，加载成功后自动选中窗口；首次打开确认需由用户在 64Gram 完成。已有窗口可直接刷新选择。
3. 输入 JavaScript 异步函数体，使用 `return` 返回可序列化结果，点击“执行脚本”。也可使用“打开并执行”一次完成打开或复用、等待就绪、执行脚本。
4. 使用“复制结果”复制完整结果；界面最多显示 2000 行。

“进入考勤示例”填入 `assets/oa-open-attendance.js` 的导航脚本，只点击唯一可见的“考勤”或“去打卡”入口，返回考勤页文字、冻结状态及按钮信息；找到多个入口时报告错误。此示例不提交打卡，也不会把进入页面当作打卡成功。当前定时任务仍为原有图片打卡模式，OA 上下班提交、成功确认和调度接入需在实际页面联调后配置。

脚本示例、编辑器和本地保存均由打卡程序提供，64Gram 不包含 OA 专用选择器或采集脚本。“保存脚本”写入数据目录的 `webview-debug.js`，此页 Ctrl+S 同样保存脚本；程序启动时读取已有脚本，也支持在外部编辑后“重新读取”。文件保存和读取不会执行脚本，也不会启动自动任务。

## 协议

请求中的 `id` 是调用方请求编号，响应沿用该值。`webview_id` 是单个网页实例的随机 ID，仅在对应实例存活期间有效；列表和执行限定在当前桥接账号的小程序中。不会因窗口顺序改变而选择其他实例。

```json
{"op":"webview_open","id":"open-1","target":"@hub_oa_prod_bot"}
```

`webview_open` 解析机器人、读取菜单信息，调用与聊天底部菜单相同的 `AttachWebView::open` 原生流程。仅匹配当前桥接账号、同一机器人且由底部菜单打开的网页实例；复用已打开的对应窗口，返回 `webview_id`、`bot_id`、`bot_menu`、`ready`、`reused`、标题和地址。不根据标题或 URL 猜测窗口。菜单缺失、非机器人、账号未解锁或 45 秒内网页未就绪时报告错误；首次确认不会自动跳过。等待期间绑定的窗口关闭时停止，不会切换到另一个窗口。

打卡程序引擎命令 `webview_open_eval` 接受 `target`、`script`、`timeout_ms`。先校验脚本及超时，再调用 `webview_open`；仅当返回有效且就绪的窗口 ID 后调用 `webview_eval`，打开失败时不执行脚本。返回的 `opened` 字段记录打开结果，脚本超时独立于打开等待。

```json
{"op":"webview_list","id":"list-1"}
```

结果的 `webviews` 数组包含 `webview_id`、`bot_id`、是否来自底部菜单的 `bot_menu`、窗口标题 `title`、页面地址 `url` 和就绪状态 `ready`。列表地址来自打开地址或最近一次成功执行结果，去除用户信息、查询参数和片段；SPA 页面内的路由变更不一定立即反映在列表中。网页尚未加载成功时不可执行脚本。

```json
{
  "op": "webview_eval",
  "id": "eval-1",
  "webview_id": "列表中返回的ID",
  "script": "await Promise.resolve();\nreturn { title: document.title };",
  "timeout_ms": 10000
}
```

成功响应示例：

```json
{
  "event": "result",
  "id": "eval-1",
  "status": "ok",
  "webview_id": "列表中返回的ID",
  "value_type": "object",
  "result": {"title": "OA"},
  "url": "https://example.invalid/attendance",
  "title": "OA"
}
```

脚本按 `AsyncFunction` 函数体执行，`this` 为当前 `window`；可访问该主页面的 DOM 和 JavaScript 全局对象。返回值采用 JSON 序列化，`value_type` 保留 JavaScript 的 `typeof`：例如 `undefined` 对应 `result: null`、`value_type: "undefined"`。循环引用和 BigInt 等无法 JSON 序列化的值会返回 `script_error`；网页内容安全策略如禁止动态函数构造，也会返回脚本错误。跨域 iframe 不在当前执行范围内。

失败同样使用 `event: "result"`，并返回 `status: "error"`、`code`、`message`，脚本异常附带 `stack`。错误代码包括：

| code | 含义 |
| --- | --- |
| `invalid_arguments` | 缺少窗口或脚本、脚本过大、超时参数越界 |
| `window_closed` | 窗口不存在或执行期间已关闭 |
| `page_not_ready` | 页面未完成加载或加载失败 |
| `page_navigated` | 等待结果时主页面发生导航 |
| `script_error` | 语法、运行、Promise 或序列化错误 |
| `timeout` | 在时限内未收到结果 |
| `result_too_large` | 返回值超过大小限制 |
| `busy` | 同一窗口已有 8 个待完成调用 |
| `session_closed` | 客户端会话结束 |

脚本最多 256 KiB，超时为 1～60000 毫秒，默认 10000。返回值的 JSON 文本最多 262144 个 JavaScript 字符，并受桥接消息大小限制。超时只停止原生调用等待，已经注入的脚本可能继续运行；程序不会自动重试执行，以免重复产生页面操作。

## 实现

`integration/checkin_bridge.*` 管理网页注册表、调用编号、定时器和结果返回。`Ui::BotWebView::Panel` 在网页创建和销毁时注册或注销，并转发导航与专用结果消息。WebView2 复用原有 `window.eval()` 和 `window.external.invoke()`；正常小程序消息处理保持原有路径。

网页关闭、导航或会话结束时结束待处理调用；连接断开后释放对应等待。脚本注入按页面当前生命周期执行，不包含页面加载前自动注入，也不能补抓注入前的完整网络请求。

## 验证

```powershell
cargo check --all-targets --locked
cargo test --release --all-targets --locked --target x86_64-pc-windows-msvc
node scripts/test-webview-eval.mjs
python scripts/test-gpui-ui.py
```

真实 WebView2 的本地页面验证（需要已有 WebView2 SDK 包和 Runtime）：

```powershell
node scripts/test-webview-eval.mjs --export build-tmp/webview-eval-cases.json
powershell -NoProfile -STA -ExecutionPolicy Bypass -File scripts/test-webview2-eval.ps1 -Cases "$PWD/build-tmp/webview-eval-cases.json" -Output "$PWD/build-tmp/webview2-results.jsonl" -Profile "$PWD/build-tmp/webview2-test-profile"
node scripts/test-webview-eval.mjs --verify-webview2 build-tmp/webview2-results.jsonl
```

PowerShell 测试的 `-Package` 参数可指定 WebView2 NuGet 包目录。测试在独立本地页面和独立存储目录运行，不登录 Telegram、不访问 OA。64Gram 空配置启动检查使用 `python scripts/test-64gram-startup.py 路径/64Gram.exe`。真实账号的 OA 脚本操作需在用户打开小程序后验证。
