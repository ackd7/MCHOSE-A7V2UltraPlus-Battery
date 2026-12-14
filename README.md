# MCHOSE A7 V2 Ultra+ Battery

Ultra-lightweight native Windows battery monitor, 4K system-tray widget, and onboard DPI / polling-rate studio for the **MCHOSE A7 V2 Ultra+** wireless mouse — rewritten in pure **Rust + Win32 / Direct2D 1.1 / DirectWrite** (`v5.0.0`).

专为 **迈从 MCHOSE A7 V2 Ultra+** 无线鼠标打造的超低占用原生 Windows 电量监控、4K 高清托盘组件与板载 DPI / 回报率调校工具（`v5.0.0` 纯原生 **Rust + Direct2D 1.1 / DirectWrite** 重构版）。

---

## 核心特性 / Highlights

- **极致轻量（Ultra-Low Footprint）**：单文件免运行时（约 **730 KB**），无 JVM / WebView2 依赖；主窗口按需挂载，关闭退回托盘即销毁 GPU 渲染画布并整理物理工作集，后台常驻物理内存仅 **~0.5–1 MB**，空闲 `0%` CPU。
- **Native 设计语言（`DESIGN.md`）**：严格遵循 [DESIGN.md](DESIGN.md) 与统一设计变量 [`src/ui/tokens.rs`](src/ui/tokens.rs) 构建——暖白底色与晨雾微光氛围层、大圆角磨砂玻璃悬浮面板、系统级排版与 `tnum` 等宽数字、克制单色琥珀点缀、呼吸态 `Now` 刻度锚点，以及悬浮胶囊标签栏 + 独立快捷刷新圆钮，支持跟随系统 / 浅色 / 深色三种外观。
- **精准电量与防抖平滑（Accurate Battery & Smoothing）**：
  - 支持 `0x11 0x06` 双 bank 解码、同轮四元组双采样一致性防抖与 2.4G 无线在线位（`linked`）校验，拒绝离线接收器旧缓存。
  - 后台只读监听 `Report 0x13` 固件主动推送，并响应系统休眠唤醒（`WM_POWERBROADCAST`）与 USB 热插拔（`WM_DEVICECHANGE`）秒级刷新。
  - 单调时钟充电电压虚高平滑滤波（插电跃升按 `1% / 60s` 平滑爬升，保留固件原始值透明展示，`Full` 状态即时 `100%`）。
- **板载双通道鼠标调校（Onboard DPI & Polling Rate）**：
  - 启动与唤醒自动回读 `0x12 0x67` 板载配置，精准区分 **USB 有线** 与 **2.4G 无线** 独立档位，支持 `125–8000 Hz` 回报率与 6 档 `100–42000` DPI（快捷预设 + 行内自定义步进）读写，写入一侧通道时自动保护另一通道既有档位索引。
- **4K 1:1 物理像素托盘与系统集成**：
  - 按显示器真实 DPI 1:1 绘制圆角方框大数字 + 充电闪电隔离角标 + 休眠 `Zzz`，支持状态去重缓存、低电量阈值气泡提醒（充电或回升自动恢复待命）、Explorer 重启托盘自愈（`TaskbarCreated`）、开机静默自启及单实例唤醒。

---

## 下载与安装 / Installation

前往 [**GitHub Releases**](https://github.com/ackd7/MCHOSE-A7V2UltraPlus-Battery/releases/latest) 下载：

- **推荐**：`MCHOSE-A7V2UltraPlus-Battery-Setup-<version>.exe` —— 中文安装向导，无需管理员权限，可选创建桌面快捷方式与开机静默自启（从 v4.x 旧版升级时自动清理约 180 MB 旧 JRE 运行时目录）。
- **便携版**：`MCHOSE-A7V2UltraPlus-Battery-Portable-<version>.zip` —— 解压即用单文件可执行程序。

---

## 构建与诊断 / Build & Diagnostics

环境要求：Windows 10/11 x64 + Rust `1.80+`（MSVC 或 `x86_64-pc-windows-gnullvm`）。

```powershell
# 运行协议、充电平滑、低电提醒与配置原子持久化单元测试
cargo test

# 编译 LTO 符号裁剪 Release 单文件
cargo build --release

# 运行严格只读的实机 HID 与更新接口诊断（不修改鼠标任何配置）
.\target\release\MCHOSE-A7V2UltraPlus-Battery.exe --diag
```

支持的启动参数：
- `--minimized`：后台静默启动驻留系统托盘
- `--diag`：命令行只读硬件与协议诊断
- `--narrow`：以紧凑单列视口启动
- `--page=0|1|2`：启动直达指定标签页（`0=电量`、`1=鼠标`、`2=设置`）
- `--about`：启动时展开版本更新日志面板

配置文件与轮转日志路径：`%LOCALAPPDATA%\MCHOSE-A7V2UltraPlus-Battery\`（`settings.json` 与旧版 100% 兼容，采用临时文件 + `MoveFileExW` 原子落盘；`app.log` 超 1 MB 自动轮转）。

---

## 许可证 / License

[MIT License](LICENSE)
