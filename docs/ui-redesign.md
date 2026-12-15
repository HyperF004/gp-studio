# GP Studio 界面重做

## 方向

深色、冷中性的原生音频工作站界面：冷灰分层表面（舞台 / 机架 / 卡片 / 抬升控件）、细描边、统一圆角与留白，只用一个暖铜色作为交互强调。字形使用微软雅黑 + 真正的雅黑粗体作为标题和按钮字重，拉丁等宽字体负责时间码与真实模型 ID。移除旧版白底默认 egui 控件、开发日志式说明和堆叠的实验标签。

## 布局与交互

- **顶部歌曲头**：品牌标识、曲名、艺人/小节/音轨/页数；右侧常驻当前音轨选择、M/S、总音量与「效果器 · N」入口。未打开乐谱时只保留安静的标题栏。
- **播放控制条**：第一行是回到开头、上一小节、主播放键（铜色圆形）、下一小节、易读时间码与自绘进度条；第二行是单行不换行的练习/视图工具组：速度、循环、跟随、节拍器、音轨声音、总音量、细分、缩放、谱面、声部。
- **窄导航轨**：只保留 4 个带自绘矢量图标的工作区入口（乐谱 / 混音 / 音源 / 输入）和底部「关于」。点击当前入口或其它入口可折叠 / 切换；一次只显示一个 304px 聚焦抽屉，主界面默认收起抽屉把舞台留给乐谱。
- **乐谱库**：最近文件卡片、当前谱面高亮、格式/小节/艺人信息、单项移除、打开按钮与拖放提示。
- **混音台**：每条音轨一张卡：轨道色点、序号、点击名称切换谱面、M/S、音色选择（鼓组显示打击乐说明）、音量与声像的铜色滑杆和百分比 / L-R 读数。
- **音源与效果**：RSE 采样开关、真实状态 / 未加载提示、AMAudio 语义 tooltip；当前音轨的 GP8 预设与信号链预览，铜色「打开音色工作台」入口；编辑后仍由既有 `apply_track_fx` / `select_rse_sound` / `ensure_rse_audible` 自动切到 RSE 试听。
- **输入与插件**：抽屉内分段切换到 LINE-IN 或插件，避免同时堆叠。LINE-IN 保留设备选择 / 刷新 / 启停、监听警告、输入输出增益 dB、噪声门与门限、限幅器、输入输出电平表与错误反馈；插件保留重新扫描、状态详情 tooltip、按命令按钮、无乐谱禁用提示、错误与报告窗。
- **欢迎页**：居中品牌徽记、简洁标题、主「打开乐谱」按钮、拖放与 Ctrl+O 提示、三张能力卡（逐轨混音 / RSE 效果链 / LINE-IN）和最近乐谱列表。
- **乐谱舞台**：页面居中、加强纸页阴影与页码胶囊，播放位置与小节高亮改为铜色系；可点击页面定位。

## 音色工作台（RSE 效果器窗口）

- 自绘无系统标题栏的居中窗口（1080×668 逻辑点，可在空白处拖动，Esc 或 × 关闭），适配 1320×760 及 1100×680 最小窗口。
- 顶部显示 RSE 采样真实状态（已启用 / 待命 / 未映射），并提供音轨选择、GP8 预设选择与「重载预设」。未映射 RSE 的音轨显示琥珀色提示，不隐藏真实警告。
- 左栏为自上而下的有序信号链：序号徽标、类别缩写瓦片、友好名称、类别 + 真实模型 ID、展开/折叠箭头；右侧控制为旁通开关、上移、下移、重置默认参数、删除。模块间绘制连接线。折叠 / 展开为按音轨记忆的纯 UI 状态。
- 展开模块显示参数旋钮：270° 铜色弧、指针、实时数值与标签；上下拖动调节（0..1 归一化值），方向键微调，双击恢复该参数默认值。普通图示均衡 Hz 频段显示 ±12 dB 读数；E30/E31 按其原生 Boss 七段范围显示 ±15 dB，E32 Acoustic 的低频/高频/琴体显示 ±12 dB、Level 显示 −36…+12 dB；音箱的 Gain/Bass/Middle/Treble/Volume 是原生 0..10 无单位旋钮，因此显示 0–100% 位置读数，不伪装成独立 dB 响应；阈值、压缩比、时间、延迟、速率显示对应单位，其余显示百分比；底层仍直接绑定 `rse_fx::FxSpec.params` 的 0..1 值，通过 `params_mut()` 动态跟随模型标签与参数个数（兼容音箱五旋钮与 EQ 多段）。
- 右栏为 67 个真实 RSE 模型的效果器库：即时搜索（名称、真实 ID、类别）、类别筛选、按类别分组的结果计数与卡片；点击任意条目即追加到当前音轨并展开、滚动到新模块。
- 旁通保留参数与位置并变暗；重置恢复模型默认值并取消旁通；重排、删除、添加、旋钮与预设切换都走原有的即时应用 / 自动切换 RSE 路径，不修改 DSP API。
- 底部仅保留一行简短提示（归一化值、模拟风格建模），详细技术说明在信息图标 tooltip 中。

## 改动文件

- `crates/gp-studio/src/main.rs`：保留并原样复用音频调度 / 混音 / RSE 同步逻辑；移除旧侧栏、旧顶栏、旧 transport、旧欢迎页与旧效果器绘制；接入新 UI 模块与 ShellState。
- `crates/gp-studio/src/ui_theme.rs`（新）：调色板、字体、egui 暗色视觉样式、文本助手。
- `crates/gp-studio/src/ui_widgets.rs`（新）：矢量图标、按钮、开关 chip、自绘滑杆、旋钮、文本截断绘制。
- `crates/gp-studio/src/ui_shell.rs`（新）：顶部歌曲头、播放控制条、导航轨、舞台、欢迎页、状态栏、弹窗与 toast。
- `crates/gp-studio/src/ui_panels.rs`（新）：乐谱库、混音台、音源与效果、LINE-IN、插件抽屉。
- `crates/gp-studio/src/ui_fx.rs`（新）：音色工作台窗口、模型友好名称、参数显示格式、搜索 / 筛选 / 手风琴状态。
- `docs/ui-redesign.md`（新）：本说明。

未修改 audio.rs / linein.rs / rse_fx.rs / rse_catalog.rs / rse_engine.rs / score.rs / dist，也未提交或推送。

## 验证与截图

- `cargo check -p gp-studio --offline`：通过，0 warnings（独立 CARGO_TARGET_DIR=target/ui-agent）。
- `cargo build -p gp-studio --offline`：通过，输出 `target/ui-agent/debug/gp-studio.exe`。
- `cargo test -p gp-studio --offline`：由 lead 在最终工作区运行通过（gp-studio 45+2 测试全过，0 warnings）。
- 真实 Windows 实例截图（Win32 截屏，150% DPI 下客户端画面，逻辑窗口 1320×760）：
  - `target/ui-shots/ui-redesign-welcome.png`：最终欢迎页。
  - `target/ui-shots/ui-redesign-score.png`：打开 `dot_tuplet.gp` 后的主界面。
  - `target/ui-shots/ui-redesign-mixer.png`：混音抽屉。
  - `target/ui-shots/ui-redesign-tone.png`：音源与效果抽屉。
  - `target/ui-shots/ui-redesign-fx.png`：音色工作台初始（10 段均衡 11 个旋钮 + 效果器库）。
  - `target/ui-shots/ui-redesign-fx-added.png`：从效果器库添加 Top 30 一体箱后，新模块自动展开并显示 5 个旋钮、快捷入口计数变为 2。
  - `target/ui-shots/ui-redesign-fx-bypass.png` / `ui-redesign-fx-reset.png`：旁通高亮与变暗、重置后恢复。
  - `target/ui-shots/ui-redesign-fx-search.png`：搜索 scream 过滤出 Screamer 过载（E03_OverdriveScreamer）。
  - `target/ui-shots/before-welcome.png` / `before-score.png`：改版前基线对照。
- 截图中的三栏、导航切换、添加、拖动旋钮（31Hz 从 -6.0 dB 变为 -2.7 dB 并触发自动切 RSE）、旁通、重置、搜索文本输入均经真实窗口操作核验。
- 遗留说明：`ui-redesign-score-1100x680.png` 是自动化调整外框尺寸时的无效截图（窗口被移出屏幕），不属于交付证据。最小窗口 1100×680 的文字/控件约束按布局宽度预算设计，但未保留有效的 1100×680 截图。
