# Codex 用量监视器

在 Codex 桌面版的输入框旁加一个上下文用量圆环，点开就能看到当前会话的 Token 明细。数据只读取本机的会话日志，不联网。

![圆环与用量面板](docs/images/hero.png)

- **随时可见**：圆环和百分比紧挨模型名称，发送消息、切换会话时数值不闪烁
- **明细面板**：上下文占用、缓存命中率、未缓存输入、缓存读取、输出
- **4 种布局 × 10 种配色**：悬浮预览，点击应用，设置自动保存
- **轻量**：Rust 编写，单个 1 MB 的程序，后台常驻内存约 10 MB，无需 Node.js

## 外观

**布局**

![四种布局](docs/images/layouts.png)

**配色**

![十种配色](docs/images/palettes.jpg)

点面板右上角的外观按钮打开选择菜单：

<img src="docs/images/appearance-menu.png" alt="外观菜单" width="480">

## 安装

系统要求：Windows 10 / 11（x64），已安装官方 Codex 桌面版（Microsoft Store 版或独立安装版）。

1. 从 [Releases](https://github.com/fitocl-W/Codex-Usage-Monitor/releases/latest) 下载 `CodexUsageMonitorSetup-<版本>.exe`
2. 运行安装程序，可自选安装位置，无需管理员权限
3. 安装后桌面和开始菜单会出现 **ChatGPT** 快捷方式（Codex 图标），以后都从它启动 Codex

从 1.x 版本升级时直接覆盖安装即可，旧的 Node 运行时和脚本会被自动清理。

## 使用

- 通过 **ChatGPT** 快捷方式启动 Codex，几秒后输入框旁出现圆环
- 点击圆环展开面板，再次点击或点击别处收起
- 如果 Codex 已经从其他入口打开，程序会提示先完全退出 Codex（包括托盘图标），再从快捷方式启动
- 外观设置保存在 `%LOCALAPPDATA%\CodexUsageMonitor\ui-settings.json`

> 若启动时提示“拒绝访问”，通常是安全软件（如腾讯电脑管家、360）拦截了启动 Codex 的操作，请在其中将本程序加入信任。

## 卸载

在 Windows **设置 → 应用** 中卸载“Codex 用量监视器”。卸载时会移除注入的界面、停止后台并删除快捷方式；外观设置文件会保留。

## 工作原理与安全说明

程序以 `--remote-debugging-port=9335` 启动 Codex，通过 Chrome DevTools 协议（CDP）向界面注入圆环和面板，同时读取 `~/.codex/sessions` 下的会话日志计算用量。

调试端口只监听 `127.0.0.1`，但 **Codex 运行期间，本机同一用户下的任何程序都能连接它并操作 Codex 界面**。请不要在共用或不可信的电脑上使用。

## 从源码构建

需要 Rust（stable，MSVC 工具链）和 [Inno Setup 6](https://jrsoftware.org/isinfo.php)。

```powershell
.\build.ps1
```

生成 `dist\CodexUsageMonitorSetup-<版本>.exe`。目录结构：

| 目录 | 内容 |
|---|---|
| `crates/app` | 主程序：启动 Codex、管理后台、安装/卸载 |
| `crates/inject` | CDP 连接与界面注入 |
| `crates/usage` | 会话日志解析与用量统计 |
| `crates/setup` | 快捷方式与图标 |
| `ui/` | 注入到 Codex 的界面脚本 |
| `installer/` | 安装程序脚本与图片 |

排查问题时可运行 `codex-usage-monitor.exe --diagnose` 查看 Codex 安装位置、调试端口和后台状态。

## 许可

[MIT](LICENSE)。第三方来源与字体许可见 [NOTICE.md](NOTICE.md)。本项目为非官方工具，与 OpenAI 无关。
